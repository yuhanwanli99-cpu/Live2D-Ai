//! 进程型 Mod 与宿主之间的**版本化本机能力协议**（S6，2026-11-28）。
//!
//! # 为什么单独一个 crate
//!
//! 宿主与桌宠分别住在两个仓库，各自都要能在没有对方源码目录时构建。协议
//! 是两边唯一的编译期共享物：宿主发 protocol = "2" 的清单时注入连接地址与
//! 一次性令牌，Mod 用它们握手、上报就绪、调用能力、接收事件。**两边都不
//! 依赖对方的实现 crate**，只依赖本 crate 的数据形状与纯函数。
//!
//! # 协议版本
//!
//! - "1"：schema 2 的**基础进程包**（stdout 单独一行 READY）。没有本协议的
//!   握手；旧包按原方式运行，本 crate 不参与。
//! - "2"：能力协议。启动上下文由宿主注入，READY 仍保留为「进程与协议
//!   已就绪」的兼容判据；POST /ready 另行表示「窗口与能力已就绪」。
//! - 其余版本：宿主在启动前拒绝，失败原因写明「协议不兼容」与支持范围。
//!
//! # 传输
//!
//! HTTP 请求/响应（本机回环，Bearer 令牌）承载握手、就绪、错误与能力调用；
//! 单向 WebSocket 承载宿主 -> Mod 的事件、播放电平与快照。WS 不读客户端帧
//! （与宿主既有 WS 纪律一致），客户端命令全部走 HTTP。
//!
//! # 断线语义
//!
//! 事件带**宿主全局单调**的 seq。客户端记住最后处理过的 seq，重连时带
//! after，宿主优先补发环内事件；环不覆盖时发 snapshot（权威状态，含
//! seq），客户端**无条件采纳快照**并丢弃 seq <= 快照 seq 的旧事件。
//! 因此断线恢复不会重复执行旧事件。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 宿主支持的基础进程包协议（stdout READY）。
pub const PROTOCOL_V1: &str = "1";
/// 能力协议版本（S6）。
pub const PROTOCOL_V2: &str = "2";
/// stdout 中区别命令响应与普通日志的前缀。
pub const STDIO_REPLY_PREFIX: &str = "L2D_REPLY ";
pub const STDIO_CONTROL_READY: &str = "L2D_CONTROL";

/// 进程包的会话提示词有独立的来源槽，和旧工厂保留的槽隔离。
pub fn process_prompt_owner(id: &str) -> String {
    format!("process:{id}")
}
/// 宿主支持的协议范围（清单 protocol 必须逐字命中其中之一）。
pub const SUPPORTED_PROTOCOLS: &[&str] = &[PROTOCOL_V1, PROTOCOL_V2];

/// 该协议串是否是宿主支持的。
pub fn supports(protocol: &str) -> bool {
    SUPPORTED_PROTOCOLS.contains(&protocol)
}

/// 该协议串是否走能力协议（需要启动上下文与握手）。
pub fn is_capability_protocol(protocol: &str) -> bool {
    protocol == PROTOCOL_V2
}

/// 不兼容时的稳定文案（宿主 failed[].reason 与桌宠启动失败共用）。
pub fn incompatible_message(got: &str) -> String {
    format!(
        "协议不兼容：清单声明 protocol={got:?}，宿主支持 {}",
        SUPPORTED_PROTOCOLS
            .iter()
            .map(|p| format!("{p:?}"))
            .collect::<Vec<_>>()
            .join(" / ")
    )
}

/// 能力名（握手请求 / 授权 / 就绪上报共用，大小写敏感）。
pub mod capability {
    pub const PLAYBACK: &str = "playback";
    pub const SPEECH: &str = "speech";
    pub const MODEL_CATALOG: &str = "model_catalog";
    pub const OWN_CONFIG: &str = "own_config";
    pub const APP_LAUNCHER: &str = "app_launcher";
    pub const FRONTEND_EVENTS: &str = "frontend_events";
    pub const SESSION_SAY: &str = "session_say";

    /// 桌宠完整运行时必需的最小集合（宿主据此判断「功能就绪」）。
    pub const DESK_PET_REQUIRED: &[&str] = &[
        PLAYBACK,
        SPEECH,
        MODEL_CATALOG,
        OWN_CONFIG,
        APP_LAUNCHER,
        FRONTEND_EVENTS,
        SESSION_SAY,
    ];

    /// 宿主当前能授予的全部能力（顺序稳定，便于测试与排障）。
    pub const ALL: &[&str] = DESK_PET_REQUIRED;
}

/// 能力调用方法名（POST /api/v1/mod-runtime/call 的 method）。
pub mod method {
    pub const PLAYBACK_SNAPSHOT: &str = "playback.snapshot";
    pub const SPEECH_RECOGNIZE: &str = "speech.recognize";
    pub const MODEL_CATALOG: &str = "model.catalog";
    pub const CONFIG_GET: &str = "config.get";
    pub const CONFIG_PATCH: &str = "config.patch";
    pub const APP_OPEN_SESSION: &str = "app.open_session";
    pub const SESSION_DRAFT: &str = "session.draft";
    pub const SESSION_SAY: &str = "session.say";
    pub const SESSION_PROMPT: &str = "session.prompt";
    /// `text.generate` 使用宿主当前的语言模型。参数为 `text`，可选
    /// `system` 和 `timeout_ms`，结果为 `{"text": "..."}`。
    pub const TEXT_GENERATE: &str = "text.generate";
    pub const EVENT_SNAPSHOT: &str = "event.snapshot";
}

/// 稳定错误码（host 与 Mod 共用；只增不改）。
pub mod error_code {
    pub const BAD_REQUEST: &str = "bad_request";
    pub const UNAUTHORIZED: &str = "unauthorized";
    pub const SESSION_NOT_FOUND: &str = "session_not_found";
    pub const PROTOCOL_INCOMPATIBLE: &str = "protocol_incompatible";
    pub const ALREADY_READY: &str = "already_ready";
    pub const UNSUPPORTED_METHOD: &str = "unsupported_method";
    pub const CAPABILITY_UNAVAILABLE: &str = "capability_unavailable";
    pub const CONFIG_REJECTED: &str = "config_rejected";
    pub const SPEECH_FAILED: &str = "speech_failed";
    pub const SESSION_UNAVAILABLE: &str = "session_unavailable";
    pub const APP_UNAVAILABLE: &str = "app_unavailable";
    pub const HOST_UNREACHABLE: &str = "host_unreachable";
    pub const MODEL_UNAVAILABLE: &str = "model_unavailable";
    pub const WINDOW_FAILED: &str = "window_failed";
    pub const PET_ALREADY_RUNNING: &str = "pet_already_running";
    pub const HOST_CONTEXT_MISSING: &str = "host_context_missing";
}

/// 启动上下文的环境变量名（宿主注入，Mod 读取）。
pub mod env {
    pub const HOST_URL: &str = "LIVE2D_MOD_HOST_URL";
    pub const TOKEN: &str = "LIVE2D_MOD_TOKEN";
    pub const MOD_ID: &str = "LIVE2D_MOD_ID";
    pub const MOD_VERSION: &str = "LIVE2D_MOD_VERSION";
    pub const PROTOCOL: &str = "LIVE2D_MOD_PROTOCOL";
    pub const INSTANCE: &str = "LIVE2D_MOD_INSTANCE";
}

/// 启动上下文（宿主在 spawn 时注入；Mod 只读）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchContext {
    pub host_url: String,
    pub token: String,
    pub mod_id: String,
    pub mod_version: String,
    pub protocol: String,
    pub instance: u64,
}

impl LaunchContext {
    /// 从进程环境读取；缺任一必需项 -> Err（Mod 必须如实失败，不猜地址）。
    pub fn from_env() -> Result<Self, String> {
        let get = |key: &str| {
            std::env::var(key)
                .ok()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| format!("缺少环境变量 {key}"))
        };
        let host_url = get(env::HOST_URL)?;
        let token = get(env::TOKEN)?;
        let mod_id = get(env::MOD_ID)?;
        let mod_version = get(env::MOD_VERSION)?;
        let protocol = get(env::PROTOCOL)?;
        let instance = get(env::INSTANCE)?
            .parse::<u64>()
            .map_err(|e| format!("环境变量 {} 不是整数：{e}", env::INSTANCE))?;
        if !is_capability_protocol(&protocol) {
            return Err(incompatible_message(&protocol));
        }
        Ok(Self {
            host_url,
            token,
            mod_id,
            mod_version,
            protocol,
            instance,
        })
    }

    /// http://127.0.0.1:18080 -> (127.0.0.1, 18080)。
    pub fn host_and_port(&self) -> Result<(String, u16), String> {
        parse_host_url(&self.host_url)
    }
}

/// 解析 http://host:port（只接受本机 HTTP；不解析路径/HTTPS）。
pub fn parse_host_url(url: &str) -> Result<(String, u16), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("宿主地址必须是 http://host:port：{url:?}"))?;
    let (host, port) = rest
        .rsplit_once(':')
        .ok_or_else(|| format!("宿主地址缺端口：{url:?}"))?;
    if host.is_empty() || host.contains('/') {
        return Err(format!("宿主地址不合法：{url:?}"));
    }
    let port = port
        .parse::<u16>()
        .map_err(|e| format!("宿主端口不合法：{e}"))?;
    Ok((host.to_string(), port))
}

/// 握手请求（Mod -> host）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: String,
    pub mod_id: String,
    pub mod_version: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// 上次处理过的事件序号（0 = 新进程，只要快照）。
    #[serde(default)]
    pub last_event_seq: u64,
    #[serde(default)]
    pub last_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowInfo>,
}

/// 握手响应（host -> Mod）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    pub protocol: String,
    pub host_version: String,
    pub mod_id: String,
    pub session_id: String,
    pub capabilities: Vec<String>,
    pub event_seq: u64,
    pub epoch: u64,
    pub config: Value,
    pub model: ModelCatalogInfo,
    pub playback: PlaybackSnapshot,
    pub frontend: FrontendSnapshotInfo,
}

/// 播放快照：active=false 时嘴必须闭；mouth=None 是能力缺省（按 0 处理）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct PlaybackSnapshot {
    pub active: bool,
    #[serde(default)]
    pub mouth: Option<f32>,
}

/// 模型目录快照（绝对根 + 相对 model3 路径；与宿主 ModModelCatalog 同形）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ModelCatalogInfo {
    pub root: String,
    pub builtin_rel_path: String,
    #[serde(default)]
    pub entries: Vec<ModelEntryInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelEntryInfo {
    pub name: String,
    pub rel_path: String,
}

/// 前端权威快照（溢出 / 断线恢复的唯一依据）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FrontendSnapshotInfo {
    pub last_seq: u64,
    pub epoch: u64,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub turn: Option<u64>,
    pub voice_active: bool,
}

/// 一条前端事件（宿主 -> Mod；seq 是宿主全局单调序号）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontendEventInfo {
    pub seq: u64,
    pub epoch: u64,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub turn: Option<u64>,
    /// user_line / sentence / voice_started / voice_ended / new_epoch
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<ReplyProgressInfo>,
}

/// 同一轮次使用同一个消息编号。正文是截至该版本的完整前缀，可覆盖更新。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyProgressInfo {
    pub message_id: u64,
    pub revision: u64,
    pub ended: bool,
}

/// 事件种类字符串（与宿主 FrontendEventKind::as_str 对齐）。
pub mod event_kind {
    pub const USER_LINE: &str = "user_line";
    pub const SENTENCE: &str = "sentence";
    pub const REPLY_PROGRESS: &str = "reply_progress";
    pub const VOICE_STARTED: &str = "voice_started";
    pub const VOICE_ENDED: &str = "voice_ended";
    pub const NEW_EPOCH: &str = "new_epoch";
}

/// 窗口信息（就绪上报与排障共用）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct WindowInfo {
    pub opened: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<f32>,
}

/// 功能就绪上报（窗口与能力都可用之后；与 stdout READY 分开）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReadyReport {
    pub window: WindowInfo,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// 失败上报（可定位：稳定 code + 人话 + 是否可重试）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorReport {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub retryable: bool,
}

/// 正常关窗上报（不是失败）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseReport {
    pub reason: String,
}

/// 能力调用请求（POST /api/v1/mod-runtime/call）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallRequest {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// 能力调用响应。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallResponse {
    pub id: u64,
    pub ok: bool,
    #[serde(default)]
    pub result: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ProtocolError>,
}

/// 调用错误（稳定 code + 人话；不含密钥 / 上游响应体）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolError {
    pub code: String,
    pub message: String,
}

impl ProtocolError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }
}

/// 宿主 -> Mod 的 WS 帧外壳。type 决定 data 的解释。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamFrame {
    #[serde(rename = "type")]
    pub frame_type: String,
    #[serde(default)]
    pub data: Value,
}

pub mod frame_type {
    /// 连接建立后的权威快照（环不覆盖 / 新进程）。
    pub const SNAPSHOT: &str = "snapshot";
    /// 增量前端事件；data 为 FrontendEventInfo。
    pub const EVENT: &str = "event";
    /// 播放电平（约 30 Hz）；data 为 PlaybackSnapshot。
    pub const PLAYBACK: &str = "playback";
    /// 事件环出现缺口，客户端必须采纳快照。
    pub const RESYNC: &str = "resync";
    /// 宿主即将/已经停止该 Mod。
    pub const SHUTDOWN: &str = "shutdown";
    /// 心跳。
    pub const HEARTBEAT: &str = "heartbeat";
}

/// 就绪判定：授权能力是否覆盖桌宠必需集；缺谁就报谁。
pub fn missing_required(granted: &[String]) -> Vec<String> {
    capability::DESK_PET_REQUIRED
        .iter()
        .filter(|need| !granted.iter().any(|have| have == *need))
        .map(|need| (*need).to_string())
        .collect()
}

/// 基础 64 编码（协议里的语音整段音频用；不引入额外依赖）。
pub fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// 标准 base64 解码（拒绝非字母表字符与坏填充）。
pub fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    if text.len() % 4 != 0 {
        return Err("base64 长度必须是 4 的倍数".to_string());
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let chunks = text.len() / 4;
    for (index, chunk) in text.as_bytes().chunks(4).enumerate() {
        let last = index + 1 == chunks;
        let mut values = [0_u8; 4];
        let mut padding = 0;
        for (slot, byte) in chunk.iter().enumerate() {
            if *byte == b'=' {
                if !last || slot < 2 {
                    return Err("base64 填充位置不合法".to_string());
                }
                padding += 1;
                values[slot] = 0;
            } else {
                values[slot] = decode_symbol(*byte)?;
            }
        }
        let triple = (u32::from(values[0]) << 18)
            | (u32::from(values[1]) << 12)
            | (u32::from(values[2]) << 6)
            | u32::from(values[3]);
        out.push((triple >> 16) as u8);
        if padding < 2 {
            out.push((triple >> 8) as u8);
        }
        if padding < 1 {
            out.push(triple as u8);
        }
    }
    Ok(out)
}

fn decode_symbol(byte: u8) -> Result<u8, String> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        other => Err(format!("base64 含非法字符 {:?}", other as char)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_protocol_range_is_explicit() {
        assert!(supports("1"));
        assert!(supports("2"));
        assert!(!supports("3"));
        assert!(!supports(""));
        assert!(is_capability_protocol("2"));
        assert!(!is_capability_protocol("1"));
        let message = incompatible_message("3");
        assert!(message.contains("协议不兼容"), "{message}");
        assert!(message.contains("\"1\""), "{message}");
        assert!(message.contains("\"2\""), "{message}");
    }

    #[test]
    fn host_url_parser_only_accepts_http_host_port() {
        assert_eq!(
            parse_host_url("http://127.0.0.1:18080").unwrap(),
            ("127.0.0.1".to_string(), 18080)
        );
        for bad in ["https://127.0.0.1:1", "http://127.0.0.1", "http://x/y:1"] {
            assert!(parse_host_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn missing_required_reports_names_in_stable_order() {
        let granted = vec![
            capability::SPEECH.to_string(),
            capability::PLAYBACK.to_string(),
        ];
        let missing = missing_required(&granted);
        assert_eq!(
            missing,
            vec![
                capability::MODEL_CATALOG.to_string(),
                capability::OWN_CONFIG.to_string(),
                capability::APP_LAUNCHER.to_string(),
                capability::FRONTEND_EVENTS.to_string(),
                capability::SESSION_SAY.to_string(),
            ]
        );
    }

    #[test]
    fn base64_round_trips_every_length_class() {
        for len in 0_usize..=64 {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let encoded = base64_encode(&bytes);
            assert_eq!(encoded.len(), len.div_ceil(3) * 4, "len={len}");
            assert_eq!(base64_decode(&encoded).unwrap(), bytes, "len={len}");
        }
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_decode("Zm9v").unwrap(), b"foo");
        for bad in ["Zg=", "Z===", "!!!!", "Zm9v\n"] {
            assert!(base64_decode(bad).is_err(), "{bad:?}");
        }
    }
}

#[cfg(test)]
#[test]
fn protocol_two_allows_optional_reply_fields() {
    let legacy = serde_json::json!({"seq":1,"epoch":1,"kind":"sentence","text":"旧宿主"});
    let old: FrontendEventInfo = serde_json::from_value(legacy).unwrap();
    assert!(old.reply.is_none());
    let new = serde_json::json!({"seq":2,"epoch":1,"turn":4,"kind":"reply_progress","text":"新",
        "reply":{"message_id":4,"revision":1,"ended":false}});
    let current: FrontendEventInfo = serde_json::from_value(new).unwrap();
    assert_eq!(current.reply.unwrap().message_id, 4);
}
