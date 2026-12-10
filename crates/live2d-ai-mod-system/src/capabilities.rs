//! 其余通用宿主能力（desk-pet 拆分 M1，2026-11-21）。
//!
//! 本文件承载 Frontend Events / Readiness 之外的五项可选能力，全部遵守同一条
//! 纪律：**默认不可用**（`enabled() == false` / 空读数 / `Err(Unconfigured)`），
//! Mod 必须能察觉缺失并如实报告，不假装成功。
//!
//! | 能力 | 类型 | 主要语义 |
//! |---|---|---|
//! | Playback Snapshot | [`ModPlayback`] | 只读 `playback_active` + 实际输出 `mouth_level`；browser / 无声卡 / 失败为 `None` |
//! | Speech Recognizer | [`ModSpeechRecognizer`] | Mod 在**自己的 ASR worker** 里提交整段音频；密钥、上游、超时留在宿主 |
//! | Model Catalog | [`ModModelCatalog`] | 唯一模型根 + 内建模型相对路径 + 根内扫描结果；不建第二根 |
//! | Own Config Writer | [`ModOwnConfig`] | 提交本 Mod 的 namespaced config patch；宿主**单写者**合并 + 原子持久化 |
//! | App Launcher | [`ModAppLauncher`] | 打开宿主 `/app/` URL；不写死端口 |
//!
//! 全部使用普通 Rust 数据 + `Arc<dyn Fn>`，不暴露 HWND / wgpu / desktop 私有
//! 类型 / 密钥 / 原始上游响应。

use std::path::PathBuf;
use std::sync::Arc;

// ------------------------------------------------------------------ Playback

/// 一次播放读数（全部**只读快照**，无副作用）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaybackReading {
    /// 宿主侧当前是否有音频在播（服务端 cpal：环未排空；browser：浏览器上报）。
    pub playback_active: bool,
    /// 实际输出的口型电平 ∈ [0,1]。
    ///
    /// `None` = 宿主没有可读的真实输出（browser 输出 / 无声卡 / cpal 失败）——
    /// 消费方必须把原生口型按 0 处理，**不得**用布尔伪造电平。
    pub mouth_level: Option<f32>,
}

/// Playback Snapshot 能力（注入 [`crate::services::ModServices`]）。
#[derive(Clone)]
pub struct ModPlayback {
    inner: Option<Arc<dyn Fn() -> PlaybackReading + Send + Sync>>,
}

impl ModPlayback {
    /// 未注入的空实现：读数恒 `{ playback_active: false, mouth_level: None }`。
    pub fn disabled() -> Self {
        Self { inner: None }
    }

    /// 由宿主注入实现（读数闭包必须无锁或短锁、无 IO、无等待）。
    pub fn new(f: impl Fn() -> PlaybackReading + Send + Sync + 'static) -> Self {
        Self {
            inner: Some(Arc::new(f)),
        }
    }

    /// 该能力是否可用。
    pub fn enabled(&self) -> bool {
        self.inner.is_some()
    }

    /// 读一次快照。
    pub fn read(&self) -> PlaybackReading {
        match &self.inner {
            Some(f) => f(),
            None => PlaybackReading {
                playback_active: false,
                mouth_level: None,
            },
        }
    }
}

// -------------------------------------------------------------------- Speech

/// 语音识别请求的音频容器（由生产方——录音侧——声明）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechAudio {
    /// 16 位 PCM WAV。
    Wav,
    /// Ogg Opus。
    OggOpus,
}

/// 一次语音识别请求：**整段**音频（不做流式）。
#[derive(Debug, Clone)]
pub struct SpeechRequest {
    /// 完整音频字节（容器形态，宿主直接上行，不重编码）。
    pub audio: Vec<u8>,
    /// 容器类型。
    pub audio_kind: SpeechAudio,
}

/// 语音识别失败分类（与宿主 HTTP 端点同一套稳定 code 族）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechError {
    /// `asr_unconfigured`：`[asr].api_key_env` 未声明或值为空（不打上游）。
    Unconfigured,
    /// `asr_invalid_input`：空音频 / 容器不符（本机门禁）。
    InvalidInput,
    /// `asr_too_large`：超过宿主上传上限（本机拒收，不打上游）。
    TooLarge,
    /// `asr_too_long`：WAV 时长超上限（本机拒收，不打上游）。
    TooLong,
    /// `asr_upstream_error`：上游返回非 2xx；`code` 携带细码（如 `asr_upstream_401`）。
    Upstream { code: String },
    /// `asr_upstream_unreachable`：网络不可达 / 超时。
    Unreachable,
}

impl SpeechError {
    /// 稳定 code 族名（state_json / 日志 / 前端分支用）。
    pub const fn code(&self) -> &'static str {
        match self {
            SpeechError::Unconfigured => "asr_unconfigured",
            SpeechError::InvalidInput => "asr_invalid_input",
            SpeechError::TooLarge => "asr_too_large",
            SpeechError::TooLong => "asr_too_long",
            SpeechError::Upstream { .. } => "asr_upstream_error",
            SpeechError::Unreachable => "asr_upstream_unreachable",
        }
    }
}

/// Speech Recognizer 的宿主注入签名（type alias：clippy type_complexity）。
type SpeechFn = dyn Fn(SpeechRequest) -> Result<String, SpeechError> + Send + Sync;

/// Speech Recognizer 能力（注入 [`crate::services::ModServices`]）。
///
/// **调用纪律**：`recognize` 是阻塞上游请求（含 60s 级超时），只能发生在
/// Mod **自己的 ASR worker 线程**；绝不能在 `on_event` / `state_json` /
/// HTTP 线程调用。密钥、上游 URL、超时全部留在宿主实现里，Mod 拿不到明文。
#[derive(Clone)]
pub struct ModSpeechRecognizer {
    inner: Option<Arc<SpeechFn>>,
}

impl ModSpeechRecognizer {
    /// 未注入的空实现：恒 `Err(Unconfigured)`。
    pub fn disabled() -> Self {
        Self { inner: None }
    }

    /// 由宿主注入实现（内部含本机门禁：空 / 超大 / 超长 / 密钥检查）。
    pub fn new(
        f: impl Fn(SpeechRequest) -> Result<String, SpeechError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            inner: Some(Arc::new(f)),
        }
    }

    /// 该能力是否可用。
    pub fn enabled(&self) -> bool {
        self.inner.is_some()
    }

    /// 识别整段音频，返回去空白后的文本；失败带稳定分类。
    pub fn recognize(&self, req: SpeechRequest) -> Result<String, SpeechError> {
        match &self.inner {
            Some(f) => f(req),
            None => Err(SpeechError::Unconfigured),
        }
    }
}

// ------------------------------------------------------------- ModelCatalog

/// 模型目录里的一项：显示名 + 相对模型根的 `*.model3.json` 路径（正斜杠）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCatalogEntry {
    /// 菜单 / 选择界面用的显示名。
    pub name: String,
    /// 相对模型根的路径（`/` 分隔；与宿主 skin 持久化同一格式）。
    pub rel_path: String,
}

/// 一次模型目录快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCatalog {
    /// **唯一**模型根（宿主裁决；Mod 只能在此根内解析，不建第二根）。
    pub root: PathBuf,
    /// 内建模型的相对路径（换肤的出厂兜底）。
    pub builtin_rel_path: String,
    /// 根内扫描到的模型（每个一级目录取一个 model3.json；已排序）。
    pub entries: Vec<ModelCatalogEntry>,
}

impl ModelCatalog {
    /// 优先使用所选模型，再使用出厂模型或第一个可用的导入模型。
    pub fn model_path(&self, selected: Option<&str>) -> Option<PathBuf> {
        if let Some(selected) = selected {
            let path = std::path::Path::new(selected);
            return path
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
                .then(|| self.root.join(path));
        }
        let builtin = self.root.join(&self.builtin_rel_path);
        if builtin.is_file() {
            return Some(builtin);
        }
        self.entries
            .iter()
            .filter(|entry| self.root.join(&entry.rel_path).is_file())
            .min_by(|left, right| left.rel_path.cmp(&right.rel_path))
            .map(|entry| self.root.join(&entry.rel_path))
            .or(Some(builtin))
    }
}

/// Model Catalog 能力（注入 [`crate::services::ModServices`]）。
///
/// 只读快照，不做激活：Mod 选皮后的持久化走 Own Config Writer；是否与
/// Web 全局 activate 同步是后续产品决策，本能力不隐式改动它。
#[derive(Clone)]
pub struct ModModelCatalog {
    inner: Option<Arc<dyn Fn() -> Option<ModelCatalog> + Send + Sync>>,
}

impl ModModelCatalog {
    /// 未注入的空实现：`catalog()` 恒 `None`。
    pub fn disabled() -> Self {
        Self { inner: None }
    }

    /// 由宿主注入实现。
    pub fn new(f: impl Fn() -> Option<ModelCatalog> + Send + Sync + 'static) -> Self {
        Self {
            inner: Some(Arc::new(f)),
        }
    }

    /// 该能力是否可用。
    pub fn enabled(&self) -> bool {
        self.inner.is_some()
    }

    /// 取一次目录快照；`None` = 能力不可用（注意：根读不动 ≠ 不可用——
    /// 那是 `Some` + 空 `entries`，让换肤 UI 如实显示「没有可选项」）。
    pub fn catalog(&self) -> Option<ModelCatalog> {
        match &self.inner {
            Some(f) => f(),
            None => None,
        }
    }
}

// -------------------------------------------------------------- OwnConfig

/// 一笔**已落定**提交的终态（M1R4：跨提交迟读的可判定依据）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnConfigSettlement {
    /// 提交序号（[`ModOwnConfig::submit`] 返回的那个）。
    pub seq: u64,
    /// `None` = 落盘成功；`Some(err)` = 失败原因。
    pub error: Option<String>,
}

/// 一笔提交的**终态判定**（M1R4：集中 helper，Mod 不必自行解释字段）。
///
/// `InFlight` 只在单在飞合同下唯一合法的「下一笔」上成立；未来更远的号
/// 从未被受理，归入 `Untraceable`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnConfigOutcome {
    /// 已落盘成功。
    Succeeded,
    /// 已落定失败（附宿主给出的原因）。
    Failed(String),
    /// 尚未落定（在飞；单在飞下 `pending == 1`）。
    InFlight,
    /// **结果不可追溯**：包括已落定但出了保留窗的旧号，也包括未来号 /
    /// 从未受理的号（`pending==0` 时的任何未来号、pending 时隔着更远的号）。
    /// 消费方应回读当前配置自校，不得猜测成功或失败。
    Untraceable,
}

/// 逐笔提交终态账本（M1R4：**追加式** API——不改 [`OwnConfigStatus`] 的
/// 既有布局，故不需要破改升版）。
///
/// 为什么不能只看 [`OwnConfigStatus`]：`confirmed_version` 是「最近一次
/// **成功**落盘的序号」，在「#1 失败 → #2 成功」之后等于 2，仅凭
/// `confirmed_version=2 / pending=0 / last_error=None` 无法回答「#1 成功
/// 了吗」（它与「#1 成功 #2 成功」的终态完全一致）。本账本按 seq 保留
/// 最近 K 笔（宿主实现 K = 16）终态，让迟读**可判定**。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OwnConfigLedger {
    /// 已入队、尚未落定的 patch 数（单在飞：0 或 1）。
    pub pending: u32,
    /// 已落定（成功**或**失败）的最高提交序号。
    pub settled_upto: u64,
    /// 最近 K 笔已落定提交的终态（按落定顺序，旧 → 新）。
    pub recent: Vec<OwnConfigSettlement>,
}

impl OwnConfigLedger {
    /// 按提交序号判定终态（**唯一推荐入口**）：
    ///
    /// - 在 `recent` 内 → 该行即终态；
    /// - `pending == 1 && seq == settled_upto + 1` → **在飞**（单在飞合同下
    ///   唯一合法的「下一笔」）；
    /// - 其余 → **不可追溯**：包括已出窗的历史号，也包括 `pending == 0`
    ///   时的任何未来号（从未受理——`submit` 当时已返回 `None`）以及
    ///   pending 时隔着更远的号（不可能被受理）。不得把它们虚报成在飞。
    pub fn outcome(&self, seq: u64) -> OwnConfigOutcome {
        if let Some(row) = self.recent.iter().find(|s| s.seq == seq) {
            return match &row.error {
                None => OwnConfigOutcome::Succeeded,
                Some(e) => OwnConfigOutcome::Failed(e.clone()),
            };
        }
        if self.pending == 1 && seq == self.settled_upto + 1 {
            OwnConfigOutcome::InFlight
        } else {
            OwnConfigOutcome::Untraceable
        }
    }
}

/// Own Config Writer 的可观测状态（「实时显示」与「最终确认」可区分）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OwnConfigStatus {
    /// 已入队、尚未落盘的 patch 数。
    ///
    /// M1R3 起**单在飞**：每个 Mod 同时最多一笔未决提交，取值只可能是
    /// 0 或 1——`pending == 1` 时新 `submit` 会被拒绝（UI 应合并字段或等
    /// 这笔落定）。
    pub pending: u32,
    /// 最近一次**成功落盘**的提交序号（0 = 从未成功）。
    ///
    /// 只描述「最近一次成功」，**不是**逐笔提交的判定依据：「#1 失败 →
    /// #2 成功」会把它推到 2，仅凭本字段无法回答「seq 1 成功了吗」。
    /// 逐笔终态一律用 [`ModOwnConfig::ledger`] 的
    /// [`OwnConfigLedger::outcome`]（`confirmed_version` 不得当作提交 ID
    /// 序列或成功次数）。
    pub confirmed_version: u64,
    /// 最近一次失败原因（`None` = 无失败 / 无记录）。
    ///
    /// 失败后**最近确认值**仍有效：UI 应回退显示 `confirmed_version` 的值
    /// 并报告本错误，而不是把未确认的内存值继续当「已保存」。
    pub last_error: Option<String>,
}

/// Own Config Writer 能力（注入 [`crate::services::ModServices`]）。
///
/// Mod 提交的是 `mods.<mod_id>.config` 的**字段 patch**（对象，只覆盖出现的
/// 键）；宿主侧**单写者**合并（保其它键 / 其它 Mod / enabled / 未知键）、
/// 原子写盘并同步 registry 内存。**不得**写 `live2d-ai.toml`（那是
/// [`crate::services::ModSettingsApplier`] 的地盘）。
///
/// `submit` 只做入队（有界；满 / 通道关闭 / 单在飞被拒 → 返回 `None`）——**不**在 UI 线程
/// 同步等 registry 锁；结果经 [`Self::status`] 异步观测。
#[derive(Clone)]
pub struct ModOwnConfig {
    mod_id: Option<&'static str>,
    /// 提交一份字段 patch；`Some(seq)` = 已入队并分配提交序号（见
    /// [`Self::submit`] 的确认判定），`None` = 被拒。
    #[allow(clippy::type_complexity)]
    submit_fn: Option<Arc<dyn Fn(&'static str, serde_json::Value) -> Option<u64> + Send + Sync>>,
    status_fn: Option<Arc<dyn Fn(&'static str) -> OwnConfigStatus + Send + Sync>>,
    /// M1R4：逐笔终态账本（**追加式**能力——未注入时 `ledger()` 返回
    /// `None`，既有 [`Self::status`] 行为不变）。
    ledger_fn: Option<Arc<dyn Fn(&'static str) -> OwnConfigLedger + Send + Sync>>,
}

impl ModOwnConfig {
    /// 未注入的空实现：`submit` 恒 `None`（不静默丢写）。
    pub fn disabled() -> Self {
        Self {
            mod_id: None,
            submit_fn: None,
            status_fn: None,
            ledger_fn: None,
        }
    }

    /// 由宿主注入（绑定 mod_id；见宿主侧 OwnConfigWriter 的 `for_mod`）。
    ///
    /// 不注入账本（[`Self::ledger`] 返回 `None`）——既有调用点与既有行为
    /// 逐字不变。需要逐笔终态判定的宿主用 [`Self::new_with_ledger`]。
    pub fn new(
        mod_id: &'static str,
        submit_fn: impl Fn(&'static str, serde_json::Value) -> Option<u64> + Send + Sync + 'static,
        status_fn: impl Fn(&'static str) -> OwnConfigStatus + Send + Sync + 'static,
    ) -> Self {
        Self {
            mod_id: Some(mod_id),
            submit_fn: Some(Arc::new(submit_fn)),
            status_fn: Some(Arc::new(status_fn)),
            ledger_fn: None,
        }
    }

    /// 同 [`Self::new`]，额外注入逐笔终态账本（M1R4，追加式 API）。
    pub fn new_with_ledger(
        mod_id: &'static str,
        submit_fn: impl Fn(&'static str, serde_json::Value) -> Option<u64> + Send + Sync + 'static,
        status_fn: impl Fn(&'static str) -> OwnConfigStatus + Send + Sync + 'static,
        ledger_fn: impl Fn(&'static str) -> OwnConfigLedger + Send + Sync + 'static,
    ) -> Self {
        Self {
            mod_id: Some(mod_id),
            submit_fn: Some(Arc::new(submit_fn)),
            status_fn: Some(Arc::new(status_fn)),
            ledger_fn: Some(Arc::new(ledger_fn)),
        }
    }

    /// 该能力是否可用。
    pub fn enabled(&self) -> bool {
        self.mod_id.is_some() && self.submit_fn.is_some()
    }

    /// 提交一份字段 patch。
    ///
    /// **单在飞合同**（M1R3）：每个 Mod 同时最多一笔未决提交——`status()`
    /// 的 `pending > 0` 时本调用返回 `None`（被拒，UI 应合并字段后重提，
    /// 或等这笔落定）。成功入队返回 `Some(seq)`（per-Mod 提交序号，从 1
    /// 起；被拒不分配序号）。
    ///
    /// **逐笔终态判定（M1R4，唯一正确口径）**：用 [`Self::ledger`] 的
    /// [`OwnConfigLedger::outcome(seq)`]——在账本内返回成功 / 失败原因；
    /// `pending==1 && seq==settled_upto+1` 才是在飞；其余未落定的号（含
    /// pending=0 的未来号）与出窗号都是不可追溯（回读配置自校）。
    /// **不要**再用「`confirmed_version == seq` 即成功」推断：该字段只是
    /// 「最近一次成功」的序号，跨提交时无法区分「#1 失败 #2 成功」与
    /// 「#1 成功 #2 成功」。
    ///
    /// 入队不等于落盘；结果经 [`Self::status`] / [`Self::ledger`] 异步观测。
    pub fn submit(&self, patch: serde_json::Value) -> Option<u64> {
        let (Some(id), Some(f)) = (self.mod_id, &self.submit_fn) else {
            return None;
        };
        f(id, patch)
    }

    /// 当前写回状态（pending / 最近成功序号 / 最近失败）。
    ///
    /// 逐笔终态不要从这里推断——用 [`Self::ledger`]。
    pub fn status(&self) -> OwnConfigStatus {
        let (Some(id), Some(f)) = (self.mod_id, &self.status_fn) else {
            return OwnConfigStatus::default();
        };
        f(id)
    }

    /// 逐笔提交终态账本；`None` = 宿主未提供该能力（此时只能看
    /// [`Self::status`] 的「最近一次」信息，不得推断历史提交的终态）。
    pub fn ledger(&self) -> Option<OwnConfigLedger> {
        let (Some(id), Some(f)) = (self.mod_id, &self.ledger_fn) else {
            return None;
        };
        Some(f(id))
    }
}

// ------------------------------------------------------------ AppLauncher

/// App Launcher 能力（注入 [`crate::services::ModServices`]）。
///
/// 打开宿主提供的 `/app/` 管理页（URL 含真实端口——宿主 bind 后才知道，
/// 由宿主实现拼好）；返回打开的 URL。不写死端口、不开第二服务。
#[derive(Clone)]
pub struct ModAppLauncher {
    inner: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
}

impl ModAppLauncher {
    /// 未注入的空实现：`open` 恒 `None`。
    pub fn disabled() -> Self {
        Self { inner: None }
    }

    /// 由宿主注入实现。
    pub fn new(f: impl Fn() -> Option<String> + Send + Sync + 'static) -> Self {
        Self {
            inner: Some(Arc::new(f)),
        }
    }

    /// 该能力是否可用。
    pub fn enabled(&self) -> bool {
        self.inner.is_some()
    }

    /// 打开 `/app/`；返回打开的 URL，`None` = 不可用 / 端口未就绪。
    pub fn open(&self) -> Option<String> {
        match &self.inner {
            Some(f) => f(),
            None => None,
        }
    }
}

#[cfg(test)]
#[path = "capabilities_tests.rs"]
mod tests;
