//! Host services（注入 Mod 的能力，打包而非任意 Box<dyn Fn> 堆叠）。
//!
//! E0 ADR §2：Mod 通过 `ModServices` 驱动主链路。动作由 host **固定优先级映射**
//!（不暴露自定优先级，不破坏 core 仲裁边界）。
//!
//! desk-pet 拆分 M1（2026-11-21）：新增七项**可选**通用前端宿主能力——
//! Readiness / Frontend Events / Playback / Speech / Model Catalog /
//! Own Config / App Launcher（见 [`crate::readiness`]、[`crate::frontend`]、
//! [`crate::capabilities`]）。全部默认不可用，宿主显式注入才开通；这是
//! 「Mod → 主仓」方向上唯一的新增面，不含 desktop 私有类型与密钥。

use crate::capabilities::{
    ModAppLauncher, ModModelCatalog, ModOwnConfig, ModPlayback, ModSpeechRecognizer,
};
use crate::descriptor::ModId;
use crate::frontend::FrontendEvents;
use crate::readiness::HostReadiness;
use crate::session::ModSessionPrompts;

/// 主动作请求 sender（host 端映射为固定 Mod 优先级）。
#[derive(Clone)]
pub struct ModActionSender {
    inner: std::sync::Arc<dyn Fn(ActionRequest) -> bool + Send + Sync>,
}

/// Mod 主动作请求（host 端把 mod_id 记入审计，动作走 core 仲裁）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionRequest {
    pub mod_id: ModId,
    /// 动作（6 基础动作为主；任意 core 支持的动作名）。
    pub action: &'static str,
    /// 强度 1..=3。
    pub strength: u8,
}

impl ModActionSender {
    /// 由 host 注入实现。
    pub fn new(f: impl Fn(ActionRequest) -> bool + Send + Sync + 'static) -> Self {
        Self {
            inner: std::sync::Arc::new(f),
        }
    }

    /// 提交一个动作请求；返回是否被 host 接受。
    pub fn request(&self, req: ActionRequest) -> bool {
        (self.inner)(req)
    }
}

/// 外部文本 sender（进 LLM/TTS 主链路）。
#[derive(Clone)]
pub struct SaySender {
    inner: std::sync::Arc<dyn Fn(String) -> bool + Send + Sync>,
}

impl SaySender {
    pub fn new(f: impl Fn(String) -> bool + Send + Sync + 'static) -> Self {
        Self {
            inner: std::sync::Arc::new(f),
        }
    }

    /// 发送一句话给主链路（走 LLM/TTS 对话）。
    pub fn say(&self, text: impl Into<String>) -> bool {
        (self.inner)(text.into())
    }
}

/// 事件投递回调类型（host → Mod 的有界 event channel）。
pub type ModEventFn = dyn Fn(crate::topics::ModEventTopic, &str) -> bool + Send + Sync;

/// 日志回调类型。
pub type LogFn = dyn Fn(log::Level, &str) + Send + Sync;

/// 事件投递 sender（host → Mod 的有界 event channel）。
#[derive(Clone)]
pub struct ModEventSender {
    inner: std::sync::Arc<ModEventFn>,
}

impl ModEventSender {
    pub fn new(
        f: impl Fn(crate::topics::ModEventTopic, &str) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            inner: std::sync::Arc::new(f),
        }
    }

    /// 投递一个事件（payload 为 JSON 字符串）；返回是否入队成功。
    pub fn try_emit(&self, topic: crate::topics::ModEventTopic, payload: &str) -> bool {
        (self.inner)(topic, payload)
    }
}

/// **Mod → host 动作 cue**（2026-09-16，P1-3）。
///
/// 导演把「某句该演哪条预设」交给 host，由 host 广播 WS `action_cue` 帧。
/// 方向与 `event_tx`（host → Mod）相反；未注入时为 no-op（`enabled() == false`）。
///
/// **边界**：payload 只允许
/// `{epoch, covers_upto_seq, cues:[{sentence_seq,preset_id,intensity,ttl_ms,priority,source}]}`；
/// host 侧按白名单重建帧，不直接透传任意 JSON。
#[derive(Clone)]
pub struct ModCueSender {
    inner: std::sync::Arc<dyn Fn(serde_json::Value) -> bool + Send + Sync>,
    enabled: bool,
}

impl ModCueSender {
    /// 由 host 注入实现。
    pub fn new(f: impl Fn(serde_json::Value) -> bool + Send + Sync + 'static) -> Self {
        Self {
            inner: std::sync::Arc::new(f),
            enabled: true,
        }
    }

    /// 空实现（未注入 host 通道；`send` 恒 false）。
    pub fn disabled() -> Self {
        Self {
            inner: std::sync::Arc::new(|_| false),
            enabled: false,
        }
    }

    /// 该实现是否可用（Mod 据此在 state_json 里如实报告）。
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// 投递一份动作 cue；返回是否被 host 接受。
    pub fn send(&self, cue: serde_json::Value) -> bool {
        (self.inner)(cue)
    }
}

/// Mod logger（带 mod_id 前缀，脱敏）。
#[derive(Clone)]
pub struct ModLogger {
    inner: std::sync::Arc<LogFn>,
}

impl ModLogger {
    pub fn new(f: impl Fn(log::Level, &str) + Send + Sync + 'static) -> Self {
        Self {
            inner: std::sync::Arc::new(f),
        }
    }

    pub fn info(&self, msg: &str) {
        (self.inner)(log::Level::Info, msg);
    }
    pub fn warn(&self, msg: &str) {
        (self.inner)(log::Level::Warn, msg);
    }
    pub fn error(&self, msg: &str) {
        (self.inner)(log::Level::Error, msg);
    }
}

/// Mod → host 配置写回（**一等 API**，rc.4 M4）。
///
/// 取代旧的 `__apply_settings` 事件走私：Mod 直接拿到一个
/// `Fn(namespaced JSON patch) -> bool`，host 内部复用 settings PATCH 内核
/// （apply_patch → 原子写盘 → `supervisor.reload()`）。返回 `true` = 写盘成功
/// （或无变更），`false` = 写盘失败。
///
/// **边界**：patch 是 `live2d-ai.toml` 的 namespaced JSON 形态（如
/// `{"llm":{"base_url":"..."}}`）；Mod **不得**借此写主链语义之外的键
/// （写不存在的键由 host 的 SettingsPatch 反序列化拒绝）。
#[derive(Clone)]
pub struct ModSettingsApplier {
    inner: std::sync::Arc<dyn Fn(serde_json::Value) -> bool + Send + Sync>,
}

impl ModSettingsApplier {
    /// 由 host 注入实现。
    pub fn new(f: impl Fn(serde_json::Value) -> bool + Send + Sync + 'static) -> Self {
        Self {
            inner: std::sync::Arc::new(f),
        }
    }

    /// 应用一个 namespaced JSON patch；返回写盘 + reload 是否成功。
    pub fn apply(&self, patch: serde_json::Value) -> bool {
        (self.inner)(patch)
    }
}

/// Mod → host 配置**读取**（脱敏快照；rc.4 M5）。
///
/// 与 `apply_settings` 对称：返回当前生效的 namespaced settings JSON
/// （由 host 用脱敏视图构造——**不含任何密钥明文，也不含 `api_key_env` 变量名**）。
/// 角色卡 Mod 用它记住「主链原本的 system_prompt」，从而在禁用时还原。
#[derive(Clone)]
pub struct ModSettingsReader {
    inner: std::sync::Arc<dyn Fn() -> serde_json::Value + Send + Sync>,
}

impl ModSettingsReader {
    /// 由 host 注入实现。
    pub fn new(f: impl Fn() -> serde_json::Value + Send + Sync + 'static) -> Self {
        Self {
            inner: std::sync::Arc::new(f),
        }
    }

    /// 读取当前设置快照（namespaced JSON）。
    pub fn read(&self) -> serde_json::Value {
        (self.inner)()
    }
}

/// Host 注入 Mod 的服务集合。
#[derive(Clone)]
pub struct ModServices {
    pub action_tx: ModActionSender,
    pub say_tx: SaySender,
    pub event_tx: ModEventSender,
    pub logger: ModLogger,
    /// 一等配置写回（rc.4 M4）；未注入时为「拒绝一切 patch」的默认实现。
    pub apply_settings: ModSettingsApplier,
    /// 脱敏设置读取（rc.4 M5）；未注入时返回空对象。
    pub settings: ModSettingsReader,
    /// 真实 `live2d-ai.toml` 路径（host 注入；失败时用于精确报错，不再自行探测）。
    pub config_path: String,
    /// **会话级 system_prompt 覆盖**（L1 基座，2026-09-15）。
    ///
    /// 宿主注入一张「会话 id → system_prompt」的表，Mod 据此做**按会话**的人设
    /// / 记忆分桶，而不必整段覆写全局 `persona.system_prompt`（那会把 A 会话的
    /// 卡泄漏到 B 会话）。未注入时为「不可用」空实现（[ModSessionPrompts::disabled]）。
    pub session_prompts: ModSessionPrompts,
    /// **Mod → host 动作 cue**（2026-09-16，P1-3）：导演产出的按句 cue。
    /// 未注入时为 no-op（`enabled() == false`），Mod 侧必须能察觉。
    pub cues: ModCueSender,
    // ---------------- desk-pet 拆分 M1（2026-11-21）起：通用前端宿主能力 ----------------
    // 全部「默认不可用」：显式注入才开通（与 session_prompts / cues 同一条纪律）。
    /// Host Readiness：UI 线程等待 HTTP bind 就绪（一次性端口通知）。
    pub readiness: HostReadiness,
    /// Frontend Events：订阅带序号的主链前端事件（UserLine / Sentence /
    /// Voice 边沿 / NewEpoch；有界通道 + 权威快照 resync）。
    pub frontend_events: FrontendEvents,
    /// Playback Snapshot：只读 `playback_active` + 真实输出 `mouth_level`。
    pub playback: ModPlayback,
    /// Speech Recognizer：Mod 在自己的 worker 提交整段音频；密钥留宿主。
    pub speech: ModSpeechRecognizer,
    /// Model Catalog：唯一模型根 + 内建模型相对路径 + 根内扫描结果。
    pub model_catalog: ModModelCatalog,
    /// Own Config Writer：本 Mod 的 `mods.<id>.config` 字段 patch（宿主单写者）。
    pub own_config: ModOwnConfig,
    /// App Launcher：打开宿主 `/app/` URL（端口由宿主 bind 后提供）。
    pub app_launcher: ModAppLauncher,
}

impl ModServices {
    pub fn new(
        action_tx: ModActionSender,
        say_tx: SaySender,
        event_tx: ModEventSender,
        logger: ModLogger,
    ) -> Self {
        Self {
            action_tx,
            say_tx,
            event_tx,
            logger,
            // 默认实现拒绝写入：显式注入才开通（避免单测/无 supervisor 环境静默写盘）。
            apply_settings: ModSettingsApplier::new(|_| false),
            settings: ModSettingsReader::new(|| serde_json::json!({})),
            config_path: String::new(),
            // 默认不可用：显式注入才开通（与 apply_settings 同一条纪律）。
            session_prompts: ModSessionPrompts::disabled(),
            cues: ModCueSender::disabled(),
            // M1 七项前端能力同款纪律：默认全部 disabled / unavailable。
            readiness: HostReadiness::disabled(),
            frontend_events: FrontendEvents::disabled(),
            playback: ModPlayback::disabled(),
            speech: ModSpeechRecognizer::disabled(),
            model_catalog: ModModelCatalog::disabled(),
            own_config: ModOwnConfig::disabled(),
            app_launcher: ModAppLauncher::disabled(),
        }
    }

    /// builder：注入一等配置写回（host 的 `make_services` 用）。
    pub fn with_apply_settings(mut self, applier: ModSettingsApplier) -> Self {
        self.apply_settings = applier;
        self
    }

    /// builder：注入脱敏设置读取。
    pub fn with_settings_reader(mut self, reader: ModSettingsReader) -> Self {
        self.settings = reader;
        self
    }

    /// builder：注入配置文件路径。
    pub fn with_config_path(mut self, path: impl Into<String>) -> Self {
        self.config_path = path.into();
        self
    }

    /// builder：注入会话级 system_prompt 覆盖能力（L1 基座）。
    pub fn with_session_prompts(mut self, prompts: ModSessionPrompts) -> Self {
        self.session_prompts = prompts;
        self
    }

    /// builder：注入 Mod → host 动作 cue 通道（P1-3）。
    pub fn with_cues(mut self, cues: ModCueSender) -> Self {
        self.cues = cues;
        self
    }

    /// builder：注入 Host Readiness（M1，前端宿主能力）。
    pub fn with_readiness(mut self, readiness: HostReadiness) -> Self {
        self.readiness = readiness;
        self
    }

    /// builder：注入 Frontend Events（M1，前端宿主能力）。
    pub fn with_frontend_events(mut self, frontend_events: FrontendEvents) -> Self {
        self.frontend_events = frontend_events;
        self
    }

    /// builder：注入 Playback Snapshot（M1，前端宿主能力）。
    pub fn with_playback(mut self, playback: ModPlayback) -> Self {
        self.playback = playback;
        self
    }

    /// builder：注入 Speech Recognizer（M1，前端宿主能力）。
    pub fn with_speech(mut self, speech: ModSpeechRecognizer) -> Self {
        self.speech = speech;
        self
    }

    /// builder：注入 Model Catalog（M1，前端宿主能力）。
    pub fn with_model_catalog(mut self, catalog: ModModelCatalog) -> Self {
        self.model_catalog = catalog;
        self
    }

    /// builder：注入 Own Config Writer（M1，前端宿主能力）。
    pub fn with_own_config(mut self, own_config: ModOwnConfig) -> Self {
        self.own_config = own_config;
        self
    }

    /// builder：注入 App Launcher（M1，前端宿主能力）。
    pub fn with_app_launcher(mut self, launcher: ModAppLauncher) -> Self {
        self.app_launcher = launcher;
        self
    }
}
