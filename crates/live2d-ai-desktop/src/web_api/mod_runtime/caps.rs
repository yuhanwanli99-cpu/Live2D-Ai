//! 协议 2 能力调用映射（S6，2026-11-29）。
//!
//! # 纪律：如实失败，不假装成功
//!
//! - 宿主没注入某项能力 → capability_unavailable（**不得**回一个编造的默认值）；
//! - 能力在但这一次做不成 → 协议表里的方法级失败码（speech_failed /
//!   model_unavailable / config_rejected / app_unavailable）；
//! - 未知方法 → unsupported_method。
//!
//! HTTP 层永远回 200 + CallResponse（协议 §2.5），方法级失败放在 ok:false。
//!
//! # 能力从哪来
//!
//! cli_entry 装配时把既有宿主接缝包成闭包注入（playback 晚绑定持有者、ASR 实现、
//! 模型目录扫描、OwnConfigWriter、say、原生会话拉起）。**密钥 / 上游 URL 不进
//! 任何返回值**：错误里只有稳定码与人话，与 HTTP 端点同一口径。

use std::sync::Arc;

use live2d_ai_mod_protocol::{
    CallRequest, CallResponse, ModelCatalogInfo, ModelEntryInfo, PlaybackSnapshot, ProtocolError,
    base64_decode, error_code, method,
};
use live2d_ai_mod_system::{
    FrontendEventHub, ModModelCatalog, ModPlayback, ModSpeechRecognizer, SpeechAudio, SpeechError,
    SpeechRequest,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::events::snapshot_info;

/// config.get 注入签名（read 当前 mods.<id>.config）。
pub(crate) type ConfigGetFn = dyn Fn(&str) -> Value + Send + Sync;
/// config.patch 注入签名（写回 + 同步等终态 ≤2s）。
pub(crate) type ConfigPatchFn = dyn Fn(&str, Value) -> ConfigPatchOutcome + Send + Sync;
/// 原生会话拉起签名。
pub(crate) type AppOpenFn = dyn Fn() -> Option<String> + Send + Sync;
/// 主链 say 签名（返回是否受理）。
pub(crate) type SayFn = dyn Fn(String) -> bool + Send + Sync;
pub(crate) type TextGenerateFn =
    dyn Fn(Option<&str>, &str, Option<u64>) -> Result<String, String> + Send + Sync;

/// 宿主注入的协议 2 能力集（缺省全 None = 全部 capability_unavailable）。
///
/// 全部是可克隆的句柄（Mod system 能力 / Arc 闭包），调用期间不持注册表锁。
#[derive(Clone, Default)]
pub(crate) struct Capabilities {
    pub(crate) playback: Option<ModPlayback>,
    pub(crate) speech: Option<ModSpeechRecognizer>,
    pub(crate) model_catalog: Option<ModModelCatalog>,
    /// 读 mods.<id>.config（缺 = 空对象）；读不到不影响其它字段。
    pub(crate) config_get: Option<Arc<ConfigGetFn>>,
    /// 写 mods.<id>.config 字段 patch；同步等终态由实现负责（≤2s）。
    pub(crate) config_patch: Option<Arc<ConfigPatchFn>>,
    /// 拉起原生会话；Some(url) = 已拉起，None = 本平台/本环境做不到。
    pub(crate) app_open_session: Option<Arc<AppOpenFn>>,
    /// 文本 → 主链 say；返回是否受理。
    pub(crate) say: Option<Arc<SayFn>>,
    pub(crate) session_prompts: Option<live2d_ai_mod_system::ModSessionPrompts>,
    pub(crate) text_generate: Option<Arc<TextGenerateFn>>,
}

/// config.patch 的同步终态（OwnConfigWriter 的账本判定的结果）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConfigPatchOutcome {
    /// 已落盘：提交序号 + 最近一次成功落盘序号。
    Accepted { seq: u64, confirmed_version: u64 },
    /// 被拒 / 超时 / 落盘失败（人话原因；不回显路径之外的宿主内部细节）。
    Rejected(String),
}

/// 语音识别请求参数（协议 §2.5 speech.recognize）。
#[derive(Deserialize)]
struct SpeechParams {
    audio_base64: String,
    kind: String,
}

/// 执行一次能力调用，返回协议响应（恒 ok 外壳；方法级失败在 error）。
///
/// mod_id 来自 Bearer 令牌绑定的实例（config.get / config.patch 必须有它，
/// 协议里这两个方法的 params 不带 id——id 是**连接身份**的一部分，不是参数）。
pub(crate) fn dispatch_call(
    caps: &Capabilities,
    hub: &FrontendEventHub,
    mod_id: &str,
    request: &CallRequest,
) -> CallResponse {
    let result = match request.method.as_str() {
        method::PLAYBACK_SNAPSHOT => playback_snapshot(caps),
        method::SPEECH_RECOGNIZE => speech_recognize(caps, &request.params),
        method::MODEL_CATALOG => model_catalog(caps),
        method::CONFIG_GET => config_get(caps, mod_id),
        method::CONFIG_PATCH => config_patch(caps, mod_id, &request.params),
        method::APP_OPEN_SESSION => app_open_session(caps),
        method::SESSION_DRAFT if mod_id == "desk-pet" => {
            crate::web_api::shared_draft::call(&request.params)
        }
        method::SESSION_SAY => session_say(caps, &request.params),
        method::SESSION_PROMPT => session_prompt(caps, mod_id, &request.params),
        method::TEXT_GENERATE => text_generate(caps, &request.params),
        method::EVENT_SNAPSHOT => Ok(json!(snapshot_info(&hub.snapshot()))),
        other => Err(ProtocolError::new(
            error_code::UNSUPPORTED_METHOD,
            format!("宿主不支持方法 {other:?}"),
        )),
    };
    match result {
        Ok(value) => CallResponse {
            id: request.id,
            ok: true,
            result: value,
            error: None,
        },
        Err(error) => CallResponse {
            id: request.id,
            ok: false,
            result: Value::Null,
            error: Some(error),
        },
    }
}

fn text_generate(caps: &Capabilities, params: &Value) -> Result<Value, ProtocolError> {
    let text = params["text"]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty() && text.len() <= 32 * 1024)
        .ok_or_else(|| ProtocolError::new(error_code::BAD_REQUEST, "文本为空或超出大小限制"))?;
    let system = params["system"].as_str().map(str::trim);
    if system.is_some_and(|prompt| prompt.len() > 8 * 1024) {
        return Err(ProtocolError::new(
            error_code::BAD_REQUEST,
            "系统指令超出大小限制",
        ));
    }
    let generate = caps
        .text_generate
        .as_ref()
        .ok_or_else(|| unavailable("text.generate"))?;
    generate(system, text, params["timeout_ms"].as_u64())
        .map(|text| json!({"text":text}))
        .map_err(|message| ProtocolError::new("text_failed", message))
}

fn session_prompt(caps: &Capabilities, id: &str, params: &Value) -> Result<Value, ProtocolError> {
    let prompts = caps
        .session_prompts
        .as_ref()
        .ok_or_else(|| unavailable("session.prompt"))?;
    let owner = live2d_ai_mod_protocol::process_prompt_owner(id);
    let op = params["op"].as_str().unwrap_or_default();
    match op {
        "reset" => {
            prompts.clear_owner(&owner);
            return Ok(Value::Null);
        }
        "active" => return Ok(json!(prompts.active())),
        "sessions" => {
            return Ok(json!(
                prompts
                    .sessions()
                    .into_iter()
                    .filter(|session| {
                        prompts
                            .contributions(session)
                            .iter()
                            .any(|(key, _)| key == &owner)
                    })
                    .collect::<Vec<_>>()
            ));
        }
        _ => {}
    }
    let session = params["session"]
        .as_str()
        .and_then(live2d_ai_mod_system::sanitize_session_id)
        .ok_or_else(|| ProtocolError::new(error_code::BAD_REQUEST, "无效的会话 ID"))?;
    match op {
        "get" => Ok(json!(
            prompts
                .contributions(&session)
                .into_iter()
                .find(|(key, _)| key == &owner)
                .map(|(_, text)| text)
        )),
        "set" => {
            let text = params["text"]
                .as_str()
                .filter(|text| text.len() <= 128 * 1024)
                .ok_or_else(|| ProtocolError::new(error_code::BAD_REQUEST, "提示词超出大小限制"))?;
            prompts.set_owned(&owner, &session, text);
            Ok(Value::Null)
        }
        "clear" => Ok(json!(prompts.clear_owned(&owner, &session))),
        _ => Err(ProtocolError::new(
            error_code::UNSUPPORTED_METHOD,
            "未知的会话提示词操作",
        )),
    }
}

/// 播放读数 → 协议快照（Welcome 与 playback.snapshot 共用同一份映射）。
pub(crate) fn playback_snapshot_reading(playback: &ModPlayback) -> PlaybackSnapshot {
    let reading = playback.read();
    PlaybackSnapshot {
        active: reading.playback_active,
        mouth: reading.mouth_level,
    }
}

/// 模型目录 → 协议目录（Welcome 与 model.catalog 共用同一份映射）。
pub(crate) fn model_catalog_info(snapshot: live2d_ai_mod_system::ModelCatalog) -> ModelCatalogInfo {
    ModelCatalogInfo {
        root: snapshot.root.to_string_lossy().into_owned(),
        builtin_rel_path: snapshot.builtin_rel_path,
        entries: snapshot
            .entries
            .into_iter()
            .map(|entry| ModelEntryInfo {
                name: entry.name,
                rel_path: entry.rel_path,
            })
            .collect(),
    }
}

fn playback_snapshot(caps: &Capabilities) -> Result<Value, ProtocolError> {
    let Some(playback) = caps.playback.as_ref() else {
        return Err(unavailable("playback"));
    };
    Ok(json!(playback_snapshot_reading(playback)))
}

fn speech_recognize(caps: &Capabilities, params: &Value) -> Result<Value, ProtocolError> {
    let parsed: SpeechParams = serde_json::from_value(params.clone())
        .map_err(|err| speech_failed("asr_invalid_input", format!("参数不合法：{err}")))?;
    let audio_kind = match parsed.kind.as_str() {
        "wav" => SpeechAudio::Wav,
        "ogg" => SpeechAudio::OggOpus,
        other => {
            return Err(speech_failed(
                "asr_invalid_input",
                format!("不支持的音频容器 {other:?}（只接受 wav / ogg）"),
            ));
        }
    };
    let audio = base64_decode(&parsed.audio_base64)
        .map_err(|err| speech_failed("asr_invalid_input", format!("base64 解码失败：{err}")))?;
    let Some(speech) = caps.speech.as_ref() else {
        return Err(unavailable("speech"));
    };
    match speech.recognize(SpeechRequest { audio, audio_kind }) {
        Ok(text) => Ok(json!({ "text": text })),
        Err(err) => Err(speech_failed(err.code(), speech_error_text(&err))),
    }
}

fn model_catalog(caps: &Capabilities) -> Result<Value, ProtocolError> {
    let Some(catalog) = caps.model_catalog.as_ref() else {
        return Err(unavailable("model_catalog"));
    };
    let Some(snapshot) = catalog.catalog() else {
        return Err(ProtocolError::new(
            error_code::MODEL_UNAVAILABLE,
            "宿主模型目录当前不可用",
        ));
    };
    Ok(json!(model_catalog_info(snapshot)))
}

fn config_get(caps: &Capabilities, mod_id: &str) -> Result<Value, ProtocolError> {
    let Some(get) = caps.config_get.as_ref() else {
        return Err(unavailable("own_config"));
    };
    Ok(json!({ "config": get(mod_id) }))
}

fn config_patch(caps: &Capabilities, mod_id: &str, params: &Value) -> Result<Value, ProtocolError> {
    let patch = params
        .get("patch")
        .cloned()
        .filter(Value::is_object)
        .ok_or_else(|| {
            ProtocolError::new(
                error_code::CONFIG_REJECTED,
                "params.patch 必须是 JSON 对象（字段 patch，不是整份配置）",
            )
        })?;
    let Some(patch_fn) = caps.config_patch.as_ref() else {
        return Err(unavailable("own_config"));
    };
    match patch_fn(mod_id, patch) {
        ConfigPatchOutcome::Accepted {
            seq,
            confirmed_version,
        } => Ok(json!({ "seq": seq, "confirmed_version": confirmed_version })),
        ConfigPatchOutcome::Rejected(reason) => Err(ProtocolError::new(
            error_code::CONFIG_REJECTED,
            format!("配置未落盘：{reason}"),
        )),
    }
}

fn app_open_session(caps: &Capabilities) -> Result<Value, ProtocolError> {
    let Some(open) = caps.app_open_session.as_ref() else {
        return Err(unavailable("app_launcher"));
    };
    match open() {
        Some(url) => Ok(json!({ "opened": true, "url": url })),
        None => Err(ProtocolError::new(
            error_code::APP_UNAVAILABLE,
            "宿主未能拉起原生会话（当前平台无 launcher 或端口未就绪）",
        )),
    }
}

fn session_say(caps: &Capabilities, params: &Value) -> Result<Value, ProtocolError> {
    let Some(text) = params.get("text").and_then(Value::as_str) else {
        return Err(ProtocolError::new(
            error_code::BAD_REQUEST,
            "params.text 必须是字符串",
        ));
    };
    let Some(say) = caps.say.as_ref() else {
        return Err(unavailable("session_say"));
    };
    Ok(json!({ "accepted": say(text.to_string()) }))
}

fn unavailable(capability: &str) -> ProtocolError {
    ProtocolError::new(
        error_code::CAPABILITY_UNAVAILABLE,
        format!("宿主未注入能力 {capability}"),
    )
}

fn speech_failed(stable_code: &str, text: String) -> ProtocolError {
    ProtocolError::new(error_code::SPEECH_FAILED, format!("{stable_code}：{text}"))
}

/// SpeechError 的人话（稳定码另由调用点拼在 message 前缀）。
fn speech_error_text(err: &SpeechError) -> String {
    match err {
        SpeechError::Unconfigured => "宿主未配置 ASR 密钥".to_string(),
        SpeechError::InvalidInput => "音频为空或容器不符".to_string(),
        SpeechError::TooLarge => "音频超过宿主上传上限".to_string(),
        SpeechError::TooLong => "音频时长超过上限".to_string(),
        SpeechError::Upstream { code } => format!("上游识别失败（{code}）"),
        SpeechError::Unreachable => "上游不可达（网络或超时）".to_string(),
    }
}

#[cfg(test)]
#[path = "caps_tests.rs"]
mod tests;
