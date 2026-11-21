//! 通用前端宿主能力的宿主侧装配（desk-pet 拆分 M1，2026-11-21）。
//!
//! 契约类型在 `live2d-ai-mod-system`（`readiness.rs` / `frontend.rs` /
//! `capabilities.rs`）；本模块只做**宿主实现**的拼装，供 `cli_entry` 一次性
//! 注入 [`HostChannels`](crate::mod_registry::HostChannels)：
//!
//! - Speech Recognizer：复用 `voice_asr` 的上游路径（同一密钥真源 / 超时 /
//!   错误分类），只在 **Mod 自己的 ASR worker 线程**里被调用；
//! - Model Catalog：`model_root::catalog`（唯一模型根扫描）；
//! - App Launcher：`/app/` URL 由 readiness 提供真实端口；
//! - Playback：server 音频 = cpal 环 + 真实 RMS；browser = 播放闸门 + `None`
//!   电平（服务端没有真实输出可读，如实报 `None`，不伪造）。
//!
//! 单测只覆盖**纯逻辑**（门禁 / 映射 / 不可用语义）；真实上游、真实声卡不在
//! 单测范围（与 `voice_asr` 同一纪律）。

use std::sync::Arc;

use live2d_ai_mod_system::{
    HostReadiness, ModAppLauncher, ModModelCatalog, ModPlayback, ModSpeechRecognizer,
    PlaybackReading, SpeechAudio, SpeechError, SpeechRequest,
};
use live2d_ai_runtime::asr::{AudioContainer, MAX_DURATION_MS, MAX_UPLOAD_BYTES, deepseek};

use crate::audio::MouthSnapshot;
use crate::web_api::StatusContext;
use crate::web_api::model_root;
use crate::web_api::playback_gate::PlaybackGate;
use crate::web_api::voice_asr;

/// Speech Recognizer 宿主实现：本机门禁（空 / 超大 / 超长 / 密钥）→ 复用
/// `voice_asr::run_blocking` 上游 → 分类错误。
///
/// 密钥按**调用时**的设置快照解析（`[asr].api_key_env`；不借用 `[llm]`），
/// 与 HTTP 端点同一真源；上游超时 = `voice_asr::UPSTREAM_TIMEOUT`（60s）。
pub(crate) fn speech_recognizer(status: Arc<StatusContext>) -> ModSpeechRecognizer {
    ModSpeechRecognizer::new(move |req: SpeechRequest| recognize_once(&status, req))
}

/// `speech_recognizer` 的内核（抽出来是为了可单测：门禁与错误映射不真打上游）。
fn recognize_once(status: &StatusContext, req: SpeechRequest) -> Result<String, SpeechError> {
    if req.audio.is_empty() {
        return Err(SpeechError::InvalidInput);
    }
    if req.audio.len() > MAX_UPLOAD_BYTES {
        return Err(SpeechError::TooLarge);
    }
    let container = match req.audio_kind {
        SpeechAudio::Wav => AudioContainer::Wav,
        SpeechAudio::OggOpus => AudioContainer::Ogg,
    };
    // WAV 头能读出时长才判（Ogg 不做容器解析门禁；与 HTTP 端点同一条规则）。
    if container == AudioContainer::Wav
        && let Some(ms) = live2d_ai_runtime::asr::wav_duration_ms(&req.audio)
        && ms > MAX_DURATION_MS
    {
        return Err(SpeechError::TooLong);
    }
    let settings = status.settings_snapshot();
    let Some(key) = voice_asr::asr_key(&settings) else {
        return Err(SpeechError::Unconfigured);
    };
    let upload = deepseek::AsrUpload {
        bytes: &req.audio,
        container,
    };
    match voice_asr::run_blocking(deepseek::ASR_URL, &key, &upload) {
        Ok(parsed) => Ok(parsed.text.trim().to_string()),
        Err(e) => Err(match e.upstream_status() {
            Some(s) => SpeechError::Upstream {
                code: deepseek::error_code_for(s),
            },
            None => SpeechError::Unreachable,
        }),
    }
}

/// Model Catalog 宿主实现（唯一模型根扫描；读不动根 = `Some` + 空表）。
pub(crate) fn model_catalog() -> ModModelCatalog {
    ModModelCatalog::new(|| Some(model_root::catalog()))
}

/// App Launcher 宿主实现：readiness 提供真实端口（bind 前返回 `None`）。
///
/// `open()` 有副作用（拉起浏览器），纯 URL 拼装抽在 [`app_url_when_ready`]
/// 供单测。Windows 之外没有浏览器拉起路径（原生桌宠本来就是 Windows 产品），
/// 如实返回 `None`，不假装打开了。
pub(crate) fn app_launcher(readiness: HostReadiness) -> ModAppLauncher {
    ModAppLauncher::new(move || {
        let ready = readiness.try_ready()?;
        open_app_and_url(ready.port)
    })
}

/// 拉起 `/app/` 并返回 URL（仅 Windows；其它平台 `None`）。
#[cfg(windows)]
fn open_app_and_url(port: u16) -> Option<String> {
    crate::browser::open_app(port);
    Some(crate::host_layout::app_url(port))
}

/// 非 Windows：不拉浏览器、如实 `None`（`enabled() == true` 但当前平台
/// 无此动作——比假装打开诚实）。
#[cfg(not(windows))]
fn open_app_and_url(_port: u16) -> Option<String> {
    None
}

/// readiness 就绪时的 `/app/` URL（纯函数，bind 前为 `None`；单测用）。
#[cfg(test)]
fn app_url_when_ready(readiness: &HostReadiness) -> Option<String> {
    readiness
        .try_ready()
        .map(|ready| crate::host_layout::app_url(ready.port))
}

/// Playback 宿主实现（server 音频）：cpal 环未排空 = 播放中；电平 = 真实
/// 输出 RMS 快照（`Some`）。静音不影响电平（口型与音量正交）。
pub(crate) fn playback_from_mouth_snapshot(snapshot: MouthSnapshot) -> ModPlayback {
    ModPlayback::new(move || PlaybackReading {
        playback_active: !snapshot.is_drained(),
        mouth_level: Some(snapshot.level()),
    })
}

/// Playback 宿主实现（browser 音频单源）：播放态 = 浏览器上报的忙闸门；
/// 服务端**没有**真实输出可读 → 电平如实 `None`（消费方按 0 处理）。
pub(crate) fn playback_from_browser_gate(gate: Arc<PlaybackGate>) -> ModPlayback {
    ModPlayback::new(move || PlaybackReading {
        playback_active: gate.is_busy(),
        mouth_level: None,
    })
}

/// Playback 宿主实现（server 音频但声卡打开失败 / dry-run）：能力存在但
/// 无真实输出——播放态恒 `false`、电平恒 `None`（**不伪造**，与
/// `ModPlayback::disabled` 的区别是 `enabled() == true`：Mod 报「有读数、
/// 读出来是静音」而不是「没有这个能力」）。
pub(crate) fn playback_silent() -> ModPlayback {
    ModPlayback::new(|| PlaybackReading {
        playback_active: false,
        mouth_level: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status_with_defaults() -> Arc<StatusContext> {
        Arc::new(StatusContext::new(
            live2d_ai_runtime::AppSettings::default(),
            "/nonexistent/live2d-ai.toml".to_string(),
            None,
        ))
    }

    fn wav_request(bytes: Vec<u8>) -> SpeechRequest {
        SpeechRequest {
            audio: bytes,
            audio_kind: SpeechAudio::Wav,
        }
    }

    #[test]
    fn empty_audio_is_invalid_input_without_touching_keys() {
        let status = status_with_defaults();
        let s = speech_recognizer(status);
        let err = s.recognize(wav_request(Vec::new())).unwrap_err();
        assert_eq!(err, SpeechError::InvalidInput);
    }

    #[test]
    fn oversized_audio_is_refused_locally() {
        let status = status_with_defaults();
        let s = speech_recognizer(status);
        // 超过 8 MiB：本机拒收（无需合法 WAV——大小门禁在前）。
        let err = s
            .recognize(wav_request(vec![0u8; MAX_UPLOAD_BYTES + 1]))
            .unwrap_err();
        assert_eq!(err, SpeechError::TooLarge);
        assert_eq!(err.code(), "asr_too_large");
    }

    #[test]
    fn missing_key_is_unconfigured() {
        // 缺省设置没有 [asr].api_key_env → Unconfigured（不打上游）。
        let status = status_with_defaults();
        let s = speech_recognizer(status);
        // 一小段带 WAV 头的假音频（过大小门禁；时长头声明 0，过时长门禁），
        // 让判定走到「钥匙」这一步。
        let mut wav = b"RIFF".to_vec();
        wav.extend_from_slice(&[0u8; 64]);
        let err = s.recognize(wav_request(wav)).unwrap_err();
        assert_eq!(err, SpeechError::Unconfigured);
        assert_eq!(err.code(), "asr_unconfigured");
    }

    #[test]
    fn browser_playback_reports_none_level() {
        let gate = Arc::new(PlaybackGate::new());
        let p = playback_from_browser_gate(gate);
        let r = p.read();
        assert!(!r.playback_active);
        assert_eq!(r.mouth_level, None, "browser 模式服务端无真实输出");
    }

    #[test]
    fn app_launcher_waits_for_readiness() {
        let (readiness, signal) = live2d_ai_mod_system::readiness_channel();
        let launcher = app_launcher(readiness.clone());
        // bind 前打不开（None，不开浏览器）。
        assert_eq!(launcher.open(), None);
        assert_eq!(app_url_when_ready(&readiness), None);
        // publish 后 URL 带真实端口（纯函数验证；不开真浏览器）。
        signal.publish(18123);
        let url = app_url_when_ready(&readiness).expect("就绪后应有 URL");
        assert_eq!(url, "http://127.0.0.1:18123/app/");
    }

    #[test]
    fn model_catalog_capability_is_enabled() {
        let c = model_catalog();
        assert!(c.enabled());
        // 真实文件系统扫描（仓库根含 bai 时非空；空模型环境 = 空表，两者都合法）。
        let snap = c.catalog().expect("能力可用");
        assert!(snap.root.ends_with("assets/models"));
        assert_eq!(snap.builtin_rel_path, "bai/runtime/bai.model3.json");
    }
}
