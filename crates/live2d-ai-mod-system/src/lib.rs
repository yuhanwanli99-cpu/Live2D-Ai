//! Live2D-Ai Mod 系统（节点 E E4）。
//!
//! # 定位
//!
//! 主仓库核心链路（TTS + LLM + Live2D + Web UI）通过本 crate 的 trait 接口
//! 暴露给 Mod。**Mod 是静态编译模块**——编译进当前 binary，enable/disable /
//! restart / reload_config 是运行时开关；**不支持运行期安装新 crate**（新增
//! Mod 需重新构建应用）。
//!
//! # 设计要点（对齐 E0 边界裁决 ADR）
//!
//! - **ModFactory + ModRuntime**（工厂/实例分离）：`factory.create(services,
//!   config)` 构造实例，`runtime.start(registrar)` 注册能力，`shutdown` 收尾。
//! - **ModRegistrar**：Mod 注册 settings schema / 订阅事件（返回可取消的
//!   [`SubscriptionId`]）。**不暴露**宽泛 `reload`、**不暴露**
//!   `register_action_source`（动作来源由 host 固定优先级映射）。
//! - **ModServices**：注入的 host 能力（say / action_tx / event_tx / logger），
//!   打包而非任意 `Box<dyn Fn>` 字段堆叠。
//! - **事件测试隔离**：host → Mod 经有界 channel + 独立 worker，慢 Mod 不卡
//!   supervisor（失败仅 disable，不影响主链路）。
//! - **SettingsSpec 是纯数据 schema**：前端统一渲染，禁 Mod 注入 HTML/JS。
//!
//! # 版本
//!
//! `api_version` 随本 crate SemVer 主版本递增；Mod 兼容性由它对齐。
//!
//! desk-pet 拆分 M1（2026-11-21）：新增七项**可选**通用前端宿主能力
//!（Readiness / Frontend Events / Playback / Speech / Model Catalog /
//! Own Config / App Launcher），全部以「ModServices 新字段 + with_* builder +
//! 默认不可用」的形式落地——不改任何既有 trait 语义、不破坏既有 Mod 的
//! `create(services, config)` 调用，故**不升** `MOD_API_VERSION`；后续若发生
//! 不兼容契约变化仍按仓库规则升版。
//!
//! M1R4（2026-11-22）保持同一纪律：Own Config 的逐笔终态以**追加式** API
//! 提供（[`OwnConfigLedger`] / [`OwnConfigOutcome`] / `ModOwnConfig::ledger`
//! / `ModOwnConfig::new_with_ledger`），`OwnConfigStatus` 的字段布局回到
//! M1R3 的三字段——不新增 pub 字段、不破坏外部结构体字面量构造，因此本
//! crate **仍不需要**升 `MOD_API_VERSION`。Frontend 的身份判定属于 M1 内
//! 尚未对外发布的语义（唯一消费者 D 仓按 full SHA 锁定并同步更新），事件
//! 类型 / 有界队列 / resync 等已公开形状未变。

pub mod capabilities;
pub mod descriptor;
pub mod error;
pub mod factory;
pub mod frontend;
#[cfg(feature = "process")]
pub mod process;
pub mod readiness;
pub mod registry;
pub mod services;
pub mod session;
pub mod settings;
pub mod start_cause;
pub mod status;
pub mod topics;

pub use capabilities::{
    ModAppLauncher, ModModelCatalog, ModOwnConfig, ModPlayback, ModSpeechRecognizer, ModelCatalog,
    ModelCatalogEntry, OwnConfigLedger, OwnConfigOutcome, OwnConfigSettlement, OwnConfigStatus,
    PlaybackReading, SpeechAudio, SpeechError, SpeechRequest,
};
pub use descriptor::{ModDescriptor, ModId};
pub use error::ModError;
pub use factory::{ModAction, ModFactory, ModRuntime};
pub use frontend::{
    FrontendEvent, FrontendEventHub, FrontendEventItem, FrontendEventKind, FrontendEventReceiver,
    FrontendEvents, FrontendSnapshot,
};
pub use readiness::{HostReadiness, HostReadinessSignal, HostReady, readiness_channel};
pub use registry::{ModRegistrar, SubscriptionId};
pub use services::{
    ModActionSender, ModCueSender, ModEventSender, ModLogger, ModServices, ModSettingsApplier,
    ModSettingsReader, SaySender,
};
pub use session::{
    MAX_SESSION_ID_CHARS, ModSessionPrompts, NoSessionPrompts, SESSION_PROMPT_OWNER_DEFAULT,
    SESSION_PROMPT_OWNER_MEMORY, SESSION_PROMPT_OWNER_PERSONA, SessionPromptSink,
    compose_session_prompt, owner_merge_rank, sanitize_session_id,
};
pub use settings::{ModSettingField, ModSettingsSpec, SelectOption};
pub use start_cause::{StartCause, set_start_cause, start_cause};
pub use status::ModStatus;
pub use topics::ModEventTopic;

/// Mod 系统 API 版本（对齐 [`ModDescriptor::api_version`]）。
pub const MOD_API_VERSION: u32 = 1;
