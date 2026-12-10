//! Web API 数据传输对象（DTO）层（D1 契约第一批）。
//!
//! 边界：
//! - **DTO 形态与 §6 字段对齐表一致**（snake_case，字段名固定）；
//! - **P0-1 派生 `has_api_key`**：本模块**手工**生成 DTO，**不**直接
//!   `serde_json::to_value(&AppSettings)`（后者序列化 `api_key_env` 字段名；
//!   本模块用 [`runtime::settings::view::settings_to_view`] 转脱敏视图）。
//! - **错误响应统一**（D1 §5）：`{"error":{"code","message","details"}}`，
//!   `code` 是稳定契约字符串。
//!
//! DTO 字段稳定；新增字段需先在 §6 字段表登记再实现。

use serde::Serialize;

/// `GET /api/v1/app/capabilities` 响应。
///
/// 能力快照——前端用它决定按钮/页签是否显示，**不**依赖写盘/网络。
/// `schema_version` 是契约版本（形状变化 = 递增；§6 字段表 = 宪法）。
///
/// **2026-09-12（rc.2）删除 5 个字段**：`actions` / `action_sources` /
/// `strength_levels` / `model_upload_supported` / `script_invoke_supported`。
/// 前三个描述的是**已拆除**的动作系统（`/api/v1/commands*` 端点也已删除，探到即 501）；
/// 后两个是**假广告**——multipart ZIP 上传在 `models_routes/mod.rs` 里明标
/// D3.2 后置、本批不实现，脚本调用端点同样不存在。**能力快照不得报未实现的能力**：
/// 前端拿它决定显隐，报 `true` 就是让用户点到一个必然失败的按钮。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AppInfo {
    /// 应用名（稳定字符串）。
    pub app: &'static str,
    /// 语义化版本（`env!("CARGO_PKG_VERSION")`，编译期固化）。
    pub version: &'static str,
    /// DTO schema 版本（v1 = 1；v2 = 删除动作/上传/脚本字段）。
    pub schema_version: u32,
    /// 运行时 WebSocket 端点路径。
    pub runtime_ws: &'static str,
    /// 状态 WebSocket 端点路径。
    pub state_ws: &'static str,
    /// WebSocket 协议版本（D2 引入时填）。
    pub ws_protocol_version: u32,
}

/// `GET /api/v1/app/status` 响应。
///
/// 运行时状态摘要：LLM/TTS 配置存在性 + 进程 env 是否有非空密钥。
/// 字段全部**派生**——不持可变状态。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AppStatus {
    /// 服务版本（`CARGO_PKG_VERSION`）。启动器拿它认兼容实例。
    pub version: &'static str,
    /// 本进程实际监听的 loopback 端口。未绑定时为 0。
    pub listen_port: u16,
    /// 进程启动时刻（ISO 8601 UTC，毫秒精度；启动时计算）。
    pub started_at: String,
    /// 启动至今秒数（`u64`）。
    pub uptime_s: u64,
    /// 当前生效的配置文件路径（`live2d-ai.toml` 解析路径；v1 = 启动时确定）。
    pub config_path: String,
    /// 日志写入器本次使用的目录。未启用文件日志时为空。
    pub log_dir: Option<String>,
    /// 启动器产生的标识，自重启时由替身继承。
    pub launch_id: Option<String>,
    pub model_root: String,
    pub pid: u32,
    /// 当前激活的模型 id（读真实 registry；未激活过时为内置默认模型的 id，
    /// 详见 [`crate::web_api::models_routes::active_model_id`]）。
    pub active_model_id: String,
    /// 当前模型的可加载 URL（`/models/<model3_rel_path>`；空串 = 没有模型）。
    ///
    /// 与 `active_model_id` **同源**（同一次 [`crate::web_api::models_routes::active_model`]
    /// 决策），启动时前端据此恢复舞台——不另设 DisplayPrefs / localStorage
    /// 模型字段，也不新增端点。
    pub active_model_url: String,
    /// 音频后端描述。
    pub audio: AudioStatus,
    /// LLM 配置摘要。
    pub llm: LlmStatus,
    /// TTS 配置摘要。
    pub tts: TtsStatus,
    /// dev-mode 开关（v1 = `false`；D4 命令台开启）。
    pub dev_mode: bool,
    /// 当前 epoch（v1 = 0，未接入 supervisor；D2 接入）。
    pub current_epoch: u64,
    /// 表演层摘要（2026-09-22）：`[performance]` 段配置 + 运行计数。
    ///
    /// 这是「表演层到底有没有在工作」的**可观察面**：`enabled`（配了没有）、
    /// `wired`（配齐了没有）、`plans`（成功几轮）、`fallbacks`（回退几轮）、
    /// `last_fallback`（回退原因码）。**不含正文、不含密钥**。
    pub performance: PerformanceStatus,
}

/// 表演层摘要（`[performance]` 段 + 运行计数）。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PerformanceStatus {
    /// `[performance] enabled`（配置层总闸）。
    pub enabled: bool,
    /// 开了闸且端点/模型都配齐——**这一位才是「会发 HTTP」**。
    pub wired: bool,
    /// 端点 base_url（空 = 未配）。
    pub base_url: String,
    /// 模型名（空 = 未配）。
    pub model: String,
    /// 是否配了密钥变量名（只回布尔，永不回变量名与值）。
    pub has_api_key: bool,
    /// structured 策略（`auto` / `json_schema` / `prompt`）。
    pub mode: String,
    /// 生效超时（毫秒，已钳位）。
    pub timeout_ms: u64,
    /// 成功 plan 数。
    pub plans: u64,
    /// 回退轮数（含关闸）。
    pub fallbacks: u64,
    /// noop 轮数。
    pub noops: u64,
    /// 说出台词的轮数。
    pub speak_turns: u64,
    /// 带 cue 的轮数。
    pub cue_turns: u64,
    /// 最近一次回退原因码（`performance_ok` = 没回退过）。
    pub last_fallback: String,
    /// 最近一次成功走的 structured 路（`null` = 还没成功过）。
    pub last_structured: Option<String>,
}

/// 音频后端状态（v1 占位：未启动 supervisor 时 `available=false`）。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AudioStatus {
    /// 后端名（`"alsa"` / `"pulseaudio"` / `"none"`）。
    pub backend: &'static str,
    /// 是否可用。
    pub available: bool,
    /// 当前采样率。
    pub sample_rate: u32,
    /// 当前声道数。
    pub channels: u16,
}

/// LLM 配置摘要（has_api_key 派生，**不**携带密钥）。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LlmStatus {
    /// 是否已配置 base_url（空 = 未配置）。
    pub configured: bool,
    /// 当前 base_url。
    pub base_url: String,
    /// 当前 model 名。
    pub model: String,
    /// 进程 env 中密钥变量是否解析到非空值。
    pub has_api_key: bool,
}

/// TTS 配置摘要（has_api_key 派生）。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TtsStatus {
    pub configured: bool,
    pub base_url: String,
    pub model: Option<String>,
    pub voice: String,
    pub has_api_key: bool,
    pub sample_rate: u32,
    pub channels: u16,
}

/// 统一错误响应（§5）。
///
/// 形态：`{"error":{"code":"<stable_id>","message":"<human>","details":{...}}}`。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ErrorResponse {
    /// 错误详情。
    pub error: ErrorDetail,
}

/// 错误详情（`code` / `message` / `details` 三段式）。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ErrorDetail {
    /// 稳定错误码（`invalid_payload` / `url_invalid` / `auth_failed` / ...）。
    pub code: &'static str,
    /// 人类可读描述（i18n 友好；仅 message 可演进，code 禁改动）。
    pub message: String,
    /// 附加字段（`field` / `value` / `id` 等；按 `code` 约定）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

impl ErrorDetail {
    /// 构造错误详情（无 details）。
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    /// 构造错误详情（含 details JSON 对象）。
    pub fn with_details(
        code: &'static str,
        message: impl Into<String>,
        details: serde_json::Value,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            details: Some(details),
        }
    }
}

impl ErrorResponse {
    /// 构造错误响应包装。
    pub fn new(detail: ErrorDetail) -> Self {
        Self { error: detail }
    }
}

/// PATCH 写盘后 supervisor 装载/重载状态（D-P0C，2026-08-29）。
///
/// 与 [`crate::web_api::settings_routes::PatchResponse::apply_status`] 字段
/// 一一对应；前端按此字段决定文案（避免「已热重载并生效」与「实际 503」
/// 错位）。**前端字符串锚点**（app.js 会硬编码这些字面量；改动需同步）。
#[allow(dead_code)] // `Queued` 保留作未来异步 reload；其余变体由 settings_routes 序列化使用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyStatus {
    /// supervisor 动态创建成功（或已存在并 reload 已触发）——前端可立即
    /// 启用对话区（POST `/api/v1/chat` 会回 200 accepted）。
    Applied,
    /// 写盘成功，但 supervisor 无法动态创建（如 LLM/TTS 配置不全）；
    /// 需要重启进程或修复配置后重启。前端文案：「已保存，需重启生效」。
    RestartRequired,
    /// reload 已排队但尚未同步生效（异步生效中）。
    ///
    /// 2026-10-16（S-001）：**真的会产生**了——保存时若 supervisor 正在跑一轮，
    /// 热重载会延后到该轮收口（`reload_pending` 兜底），此时同步拿不到结果，
    /// 只能如实回「排队中」，**不得**说已生效。
    Queued,
    /// **热重载失败**（S-001，2026-10-16）：`.env` / `live2d-ai.toml` 已经写上磁盘，
    /// 但引擎没能用上新配置——它**仍在用旧配置**跑。
    ///
    /// 与 [`ApplyStatus::RestartRequired`] 刻意分开：那边是「配置不全，重启后自己
    /// 装配」，会触发服务端自重启；这边问题在配置本身，**不**触发自重启（重启解决
    /// 不了，还会把正在工作的旧引擎丢掉）。前端文案：「已保存；引擎仍用旧配置」。
    ReloadFailed,
    /// 写盘成功但无 supervisor（如 dev-only 控制平面 / 关闭 chat 引擎
    /// 模式）；reload 路径 no-op。前端文案：「已保存，配置将在下次重启后生效」。
    NoSupervisor,
}

impl ApplyStatus {
    /// 稳定字符串（前端 / 日志共用）。
    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::RestartRequired => "restart_required",
            Self::Queued => "queued",
            Self::ReloadFailed => "reload_failed",
            Self::NoSupervisor => "no_supervisor",
        }
    }
}

/// 从 [`AppSettings`] 派生 LLM 状态（不读 env——`has_api_key` 由 env_lookup 决定）。
///
/// `env_lookup` 接收 `api_key_env` 名字，返回 `Some(value)` 表示进程 env
/// 已设置非空值。`AppSettings::api_key_env` 为 `None` 或空串时
/// `has_api_key` 一律 `false`（视图层口径与 §6.2 字段对齐表一致）。
pub fn llm_status_from(
    settings: &live2d_ai_runtime::AppSettings,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> LlmStatus {
    let has_api_key = settings
        .llm
        .api_key_env
        .as_deref()
        .map(|n| !n.is_empty())
        .unwrap_or(false)
        && env_lookup(settings.llm.api_key_env.as_deref().unwrap_or(""))
            .map(|v| !v.is_empty())
            .unwrap_or(false);
    LlmStatus {
        configured: !settings.llm.base_url.is_empty(),
        base_url: settings.llm.base_url.clone(),
        model: settings.llm.model.clone(),
        has_api_key,
    }
}

/// 从 [`AppSettings`] 派生 TTS 状态。
pub fn tts_status_from(
    settings: &live2d_ai_runtime::AppSettings,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> TtsStatus {
    let has_api_key = settings
        .tts
        .api_key_env
        .as_deref()
        .map(|n| !n.is_empty())
        .unwrap_or(false)
        && env_lookup(settings.tts.api_key_env.as_deref().unwrap_or(""))
            .map(|v| !v.is_empty())
            .unwrap_or(false);
    TtsStatus {
        configured: !settings.tts.base_url.is_empty(),
        base_url: settings.tts.base_url.clone(),
        model: settings.tts.model.clone(),
        voice: settings.tts.voice.clone(),
        has_api_key,
        sample_rate: settings.tts.sample_rate,
        channels: settings.tts.channels,
    }
}

pub fn capabilities_info() -> AppInfo {
    AppInfo {
        app: "live2d-ai-desktop",
        version: env!("CARGO_PKG_VERSION"),
        schema_version: 2,
        runtime_ws: "/ws/runtime",
        state_ws: "/ws/state",
        ws_protocol_version: 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use live2d_ai_runtime::AppSettings;
    use live2d_ai_runtime::settings::view::settings_to_view;
    use live2d_ai_runtime::settings::{LlmSettings, PersonaSettings, TtsSettings};

    fn sample() -> AppSettings {
        AppSettings {
            asr: Default::default(),
            // 2026-09-16：action 段默认（幅度倍率）。
            action: Default::default(),
            // 2026-11-16：热槽段默认（不查外挂资料）。
            hotmem: Default::default(),
            // 2026-09-22：表演层默认关（[performance] 段，客户端在 host 侧构造）。
            performance: Default::default(),
            llm: LlmSettings {
                mode: live2d_ai_runtime::settings::LlmMode::Cloud,
                base_url: "http://127.0.0.1:11434/v1".into(),
                model: "qwen2.5:7b".into(),
                api_key_env: Some("LIVE2D_AI_LLM_API_KEY".into()),
                max_tokens: None,
                show_reasoning: None,
            },
            tts: TtsSettings {
                provider: live2d_ai_runtime::config::TtsProvider::OpenAi,
                mode: live2d_ai_runtime::settings::TtsMode::Cloud,
                base_url: "http://127.0.0.1:8000/v1".into(),
                model: Some("tts-1".into()),
                voice: "alloy".into(),
                response_format: "pcm".into(),
                api_key_env: Some("LIVE2D_AI_TTS_API_KEY".into()),
                sample_rate: 24_000,
                channels: 1,
            },
            persona: PersonaSettings {
                system_prompt: "你是桌宠".into(),
                max_history_pairs: 2,
            },
            dev_mode: false,
        }
    }

    /// 能力快照的**稳定字段** + 「不得再广告已拆除能力」的回归。
    ///
    /// 2026-09-12（rc.2）：动作 / 上传 / 脚本五个字段已删除。这条测试的**核心**
    /// 是断言它们**不回来**——能力快照报 `true` 等于让用户点一个必然失败的按钮。
    #[test]
    fn app_info_carries_version_and_stable_fields() {
        let info = capabilities_info();
        let json = serde_json::to_value(&info).unwrap();
        assert_eq!(json["app"], "live2d-ai-desktop");
        // version 来自编译期 CARGO_PKG_VERSION，与 workspace 的 RC 串一致。
        assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
        // v2 = 删掉动作/上传/脚本字段后的形状。
        assert_eq!(json["schema_version"], 2);
        // WS 路径。
        assert_eq!(json["runtime_ws"], "/ws/runtime");
        assert_eq!(json["state_ws"], "/ws/state");
        // 已拆除能力的字段**不得**出现在快照里。
        for gone in [
            "actions",
            "action_sources",
            "strength_levels",
            "model_upload_supported",
            "script_invoke_supported",
        ] {
            assert!(
                json.get(gone).is_none(),
                "capabilities 不得再广告已拆除能力：{gone} 仍在响应里"
            );
        }
    }

    #[test]
    fn settings_view_dto_never_leaks_key_name() {
        let s = sample();
        let view = settings_to_view(&s);
        let json = serde_json::to_string(&view).unwrap();
        // P0-1：响应里既无 api_key_env 字段名，也无任何密钥明文。
        assert!(!json.contains("api_key_env"), "暴露 env 字段名：{json}");
        assert!(
            !json.contains("LIVE2D_AI_LLM_API_KEY"),
            "env 名泄漏：{json}"
        );
        assert!(
            !json.contains("LIVE2D_AI_TTS_API_KEY"),
            "env 名泄漏：{json}"
        );
        // has_api_key 字段存在（值为 true 因为 api_key_env 非空）。
        assert!(json.contains("\"has_api_key\":true"));
        // 默认 settings（api_key_env=None）→ has_api_key=false。
        let s2 = AppSettings::default();
        let v2 = settings_to_view(&s2);
        let j_default = serde_json::to_string(&v2).unwrap();
        assert!(j_default.contains("\"has_api_key\":false"));
    }

    #[test]
    fn error_response_serializes_to_contract_shape() {
        let r = ErrorResponse::new(ErrorDetail::new(
            "invalid_payload",
            "字段 llm.base_url 不是合法 URL",
        ));
        let json: serde_json::Value = serde_json::to_value(&r).unwrap();
        assert_eq!(json["error"]["code"], "invalid_payload");
        assert!(json["error"]["message"].is_string());
        assert!(json["error"].get("details").is_none());
    }

    #[test]
    fn error_response_with_details_includes_field() {
        let r = ErrorResponse::new(ErrorDetail::with_details(
            "url_invalid",
            "字段 llm.base_url 不是合法 URL",
            serde_json::json!({"field":"llm.base_url","value":"not a url"}),
        ));
        let json: serde_json::Value = serde_json::to_value(&r).unwrap();
        assert_eq!(json["error"]["code"], "url_invalid");
        assert_eq!(json["error"]["details"]["field"], "llm.base_url");
    }

    #[test]
    fn llm_status_derives_has_api_key_from_env() {
        let s = sample();
        // 注入 env：`LIVE2D_AI_LLM_API_KEY=sk-LIVE2D_AI_LLM_API_KEY-INJECTED`。
        let st = llm_status_from(&s, &|name| {
            if name == "LIVE2D_AI_LLM_API_KEY" {
                Some("sk-LIVE2D_AI_LLM_API_KEY-INJECTED".into())
            } else {
                None
            }
        });
        assert!(st.configured);
        assert!(st.has_api_key);
        // 反向：无 env → false。
        let st = llm_status_from(&s, &|_| None);
        assert!(!st.has_api_key);
        // api_key_env 字段不在 DTO 出现。
        let json = serde_json::to_string(&st).unwrap();
        assert!(!json.contains("api_key_env"));
    }

    #[test]
    fn llm_status_unconfigured_when_base_url_empty() {
        let mut s = sample();
        s.llm.base_url.clear();
        let st = llm_status_from(&s, &|_| None);
        assert!(!st.configured);
        assert!(!st.has_api_key);
    }
}
