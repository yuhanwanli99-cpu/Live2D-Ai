//! **表演层**（导演 / 大脑）——每轮一份**合法化 JSON**，v1 口径是
//! 「**只断句 + 出 cues**」：`segments` 切分主模型原文（逐字不变，V1）+ 三族
//! 表演 cue（body / head / expression）。
//!
//! # 它在链路里的位置（与主模型的分工）
//!
//! ```text
//! 主模型（酒馆式角色扮演；无工具、无表演类预设）
//!    └─ 本轮助手原文（流式，只累积）
//!          └─► 表演层：POST {performance.base_url}/chat/completions（非流式）
//!                 └─ 一份 JSON：{"segments": [...], "cues": [...]}
//!                       ├─ segments → **一对一**送 TTS + 上屏（D22/D23，不再二次切句）
//!                       └─ cues     → 仍可解析（协议 v1 冻结），但 **rc4 起引擎
//!                          不再把它发成 ActionCue**（单 cue 写者 = 按句第二路）
//! ```
//!
//! v0 的 `speak` 字段**保留可解析（V11：缺省即旧语义）**：只有 `segments` 缺席时
//! 走旧路径；两者同现 → segments 优先、speak 忽略 + warn（O1）。
//!
//! **主模型不负责表演**：它只写剧情正文；选段 / 切分归表演层。表演层默认关
//! （`[performance] enabled=false`）——关掉时主链走「边流边切句 + 按句二路清洗 +
//! 按句规则表出 cue」的常驻路径（2026-10-17 rc4：第二路已并入核心，见
//! [`rules`] 与 `crate::conversation::engine`）。
//!
//! # 失败回退（**只有失败才回退**）
//!
//! 关 / 超时 / 非 2xx / 坏 JSON / 校验失败 → `segments=[clean_for_tts(原文)]`（v1 口径；
//! 引擎回退路径仍用 SentenceAssembler 对 clean_for_tts(原文) 切多段，D22）+ 规则 cue
//!（由 host 注入的 [RuleFallback]，单一真源是 [`rules::rule_cues_for_text`]；
//! **rc4 起引擎不再把这份 cue 发出去**，规则 cue 的唯一出口是按句第二路）。
//! 回退原因码见 [FallbackReason::code]，计数与最近原因见 [PerformanceStats]。
//!
//! # 为什么在 runtime 而不是 Mod
//!
//! 因为 `speak` 必须成为**主链 TTS / 上屏的真源**——Mod API 没有改写 TTS 文本的
//! 通道（那条纪律写死在 core-chain-baseline）。选择与并存关系见
//! docs/architecture/performance-layer-v0.md：**本模块是表演层主路由**；
//! director Mod 的 `staging_*` 与异步二路已在 rc4 退休（crate 退出注册表），
//! 规则表迁入 [`rules`] 常驻生效。

pub mod client;
pub mod plan;
pub mod prompt;
pub mod question;
pub mod rules;

#[cfg(test)]
mod tests;
/// wire / schema / 客户端 runtime 回归（tests 拆分，2026-10-17）。
#[cfg(test)]
mod tests_client_wire;
#[cfg(test)]
mod tests_golden;
#[cfg(test)]
mod tests_question;

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use serde_json::{Value, json};

pub use client::{
    DisabledPerformance, MAX_TIMEOUT_MS, MIN_TIMEOUT_MS, OpenAiPerformanceClient,
    PerformanceClient, PerformanceFuture, PerformanceReply, StructuredMode, parse_completion,
};
pub use plan::{
    AXIS_MAX, AXIS_MIN, CueAnchor, CueField, DEFAULT_TTL_MS_BODY, DEFAULT_TTL_MS_EXPRESSION,
    DEFAULT_TTL_MS_HEAD, EXPRESSION_PRESET_IDS, FieldCue, MAX_CUES, MAX_INTENSITY,
    MAX_SEGMENT_CHARS, MAX_SEGMENTS, MAX_SPEAK_CHARS, MAX_TTL_MS, MIN_INTENSITY, MIN_TTL_MS,
    PRIORITY_PERFORMANCE, PerformanceCue, PerformancePlan, PlanError, PlanWarning,
    action_cue_payload, is_expression_preset, json_schema_strict, parse_plan,
};
pub use prompt::{build_user_prompt, strip_code_fence};
// T9 问句补丁：常量 / 判据 / 纯函数住 question.rs（plan.rs 拆出，见那里的头注）。
pub use question::{
    QUESTION_EXPRESSION_ID, QUESTION_EXPRESSION_TTL_MS, QUESTION_HEAD_TTL_MS, QUESTION_HEAD_X,
    QUESTION_HEAD_Y, QUESTION_HEAD_Z, QUESTION_INTENSITY, QUESTION_MARKS, apply_question_patch,
    first_question_segment, has_question_mark,
};

/// host 注入的**规则回退**：正文 → 规则 cue（单一真源 = [`rules::rule_cues_for_text`]）。
///
/// rc4 起引擎不再把 `resolve()` 产出的 cue 发成 ActionCue（单 cue 写者）；
/// 这个闭包只影响表演层自己的 `Resolution.cues` 与测试。
pub type RuleFallback = Arc<dyn Fn(&str) -> Vec<PerformanceCue> + Send + Sync>;

/// 本轮回退原因（`None` = 表演层成功）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FallbackReason {
    /// 没有回退：用了表演层的 JSON。
    #[default]
    None,
    /// 表演层关闸（缺省）或客户端不可用 → 主链保持原行为。
    Disabled,
    /// 超时 / 连接失败 / 非 2xx / 响应里没有正文。
    RequestFailed,
    /// 拿到了正文但过不了**同一个校验器**（坏 JSON / 缺字段 / 未知 preset）。
    InvalidPlan,
    /// 主模型本轮没有正文（没有可表演的内容）。
    EmptyAssistant,
}

impl FallbackReason {
    /// 稳定回退原因码（进日志与状态面；**不含正文**）。
    pub fn code(&self) -> &'static str {
        match self {
            Self::None => "performance_ok",
            Self::Disabled => "performance_disabled",
            Self::RequestFailed => "performance_request_failed",
            Self::InvalidPlan => "performance_plan_invalid",
            Self::EmptyAssistant => "performance_empty_assistant",
        }
    }

    /// 是否真的发生了回退。
    pub fn is_fallback(&self) -> bool {
        !matches!(self, Self::None)
    }

    fn as_u8(&self) -> u8 {
        match self {
            Self::None => 0,
            Self::Disabled => 1,
            Self::RequestFailed => 2,
            Self::InvalidPlan => 3,
            Self::EmptyAssistant => 4,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Disabled,
            2 => Self::RequestFailed,
            3 => Self::InvalidPlan,
            4 => Self::EmptyAssistant,
            _ => Self::None,
        }
    }
}

/// 表演层累计计数（**只自增，不落盘**；Web 状态面读它）。
#[derive(Debug, Default)]
pub struct PerformanceStats {
    plans: AtomicU64,
    fallbacks: AtomicU64,
    noops: AtomicU64,
    cue_turns: AtomicU64,
    speak_turns: AtomicU64,
    last_reason: AtomicU8,
    /// 0 = 无 / 1 = json_schema / 2 = prompt。
    last_structured: AtomicU8,
}

impl PerformanceStats {
    /// 成功 plan 数。
    pub fn plans(&self) -> u64 {
        self.plans.load(Ordering::Relaxed)
    }
    /// 回退数（不含「本来就没开」的 [FallbackReason::Disabled]？——含，口径写死）。
    pub fn fallbacks(&self) -> u64 {
        self.fallbacks.load(Ordering::Relaxed)
    }
    /// 最近一次回退原因码。
    pub fn last_fallback(&self) -> &'static str {
        FallbackReason::from_u8(self.last_reason.load(Ordering::Relaxed)).code()
    }
    /// noop 轮数（speak 空且 cues 空）。
    pub fn noops(&self) -> u64 {
        self.noops.load(Ordering::Relaxed)
    }
    /// 说出台词的轮数。
    pub fn speak_turns(&self) -> u64 {
        self.speak_turns.load(Ordering::Relaxed)
    }
    /// 带 cue 的轮数。
    pub fn cue_turns(&self) -> u64 {
        self.cue_turns.load(Ordering::Relaxed)
    }
    /// 最近一次成功走的 structured 路（`None` = 还没成功过）。
    pub fn last_structured(&self) -> Option<&'static str> {
        match self.last_structured.load(Ordering::Relaxed) {
            1 => Some("json_schema"),
            2 => Some("prompt"),
            _ => None,
        }
    }
    /// 状态面 JSON（脱敏：没有正文、没有密钥）。
    pub fn to_json(&self) -> Value {
        let structured = match self.last_structured.load(Ordering::Relaxed) {
            1 => Some("json_schema"),
            2 => Some("prompt"),
            _ => None,
        };
        json!({
            "plans": self.plans(),
            "fallbacks": self.fallbacks(),
            "noops": self.noops.load(Ordering::Relaxed),
            "speak_turns": self.speak_turns.load(Ordering::Relaxed),
            "cue_turns": self.cue_turns.load(Ordering::Relaxed),
            "last_fallback": self.last_fallback(),
            "last_structured": structured,
        })
    }
}

/// 一次 `resolve` 的结果（引擎据此决定送不送 TTS、发不发 cue）。
#[derive(Debug, Clone, PartialEq)]
pub struct Resolution {
    /// v0 旧路径 / 回退：本轮要说的话；`None` = 不说。
    pub speak: Option<String>,
    /// v1：表演层给的**原文切分方案**（`Some` = D22 一对一送 TTS，不再二次切句）。
    pub segments: Option<Vec<String>>,
    /// 按句 cue（legacy 或 v1 信封投影；空 = 不动）。
    ///
    /// **rc4 起引擎不消费它**（写 cue 的只留主链按句第二路一处）；保留字段是
    /// 协议 v1 / 既有测试与状态语义的一部分。
    pub cues: Vec<PerformanceCue>,
    /// 回退原因（`None` = 表演层成功）。
    pub reason: FallbackReason,
    /// 成功时是否走的 structured 路（回退时 `None`）。
    pub structured: Option<bool>,
}

impl Resolution {
    /// 本轮什么都不做。
    pub fn is_noop(&self) -> bool {
        let no_text = match &self.segments {
            Some(segments) => segments.is_empty(),
            None => self.speak.is_none(),
        };
        no_text && self.cues.is_empty()
    }
}

/// 表演层运行时（host 构造并注入引擎；`Arc` 共享给状态面）。
pub struct PerformanceRuntime {
    client: Box<dyn PerformanceClient>,
    allow: Vec<String>,
    timeout_ms: u64,
    mode: StructuredMode,
    rule: Option<RuleFallback>,
    stats: Arc<PerformanceStats>,
}

impl fmt::Debug for PerformanceRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PerformanceRuntime")
            .field("client", &self.client.kind())
            .field("model", &self.client.model())
            .field("enabled", &self.client.enabled())
            .field("allow_len", &self.allow.len())
            .field("timeout_ms", &self.timeout_ms)
            .field("mode", &self.mode)
            .field("has_rule_fallback", &self.rule.is_some())
            .field("stats", &self.stats.to_json())
            .finish()
    }
}

impl PerformanceRuntime {
    /// 构造（`client` 缺省 [DisabledPerformance]）。
    pub fn new(
        client: Box<dyn PerformanceClient>,
        allow: Vec<String>,
        timeout_ms: u64,
        mode: StructuredMode,
        rule: Option<RuleFallback>,
    ) -> Self {
        Self {
            client,
            allow,
            timeout_ms,
            mode,
            rule,
            stats: Arc::new(PerformanceStats::default()),
        }
    }

    /// 计数句柄（与 Web 状态面共享同一个 `Arc`）。
    pub fn stats(&self) -> Arc<PerformanceStats> {
        Arc::clone(&self.stats)
    }

    /// 客户端是否可用（关掉时引擎走既有的流式路径）。
    pub fn enabled(&self) -> bool {
        self.client.enabled()
    }

    /// 客户端种类（状态面）。
    /// 是否已解析出 API key（**布尔**；装配同源性的可观测口径）。
    pub fn api_key_configured(&self) -> bool {
        self.client.has_api_key()
    }

    pub fn client_kind(&self) -> &'static str {
        self.client.kind()
    }

    /// 表演层会用的模型名（装配测试 / 排障；`Disabled` 时为空串）。
    pub fn model(&self) -> &str {
        self.client.model()
    }

    /// structured 策略（状态面）。
    pub fn mode(&self) -> StructuredMode {
        self.mode
    }

    /// 能力集（面板 / 状态面可看）。
    pub fn allow(&self) -> &[String] {
        &self.allow
    }

    /// 单轮解析：成功给 speak+cues，任何失败给确定性回退。
    pub async fn resolve(&self, user_text: &str, assistant_text: &str) -> Resolution {
        let assistant = assistant_text.trim();
        if !self.client.enabled() {
            return self.fallback(assistant, FallbackReason::Disabled);
        }
        if assistant.is_empty() {
            return self.fallback(assistant, FallbackReason::EmptyAssistant);
        }
        let system = match self.mode {
            StructuredMode::Prompt => prompt::SYSTEM_JSON_ONLY,
            _ => prompt::SYSTEM_STRUCTURED,
        };
        let user = prompt::build_user_prompt(user_text, assistant, &self.allow);
        let reply = match self.client.request(system, &user, self.timeout_ms).await {
            Some(reply) => reply,
            None => return self.fallback(assistant, FallbackReason::RequestFailed),
        };
        // 剥围栏是**宽容解析**，契约不变：仍然必须过同一个校验器。
        let raw = prompt::strip_code_fence(&reply.raw);
        // V1 拼接基准 = 送进提示词的**同一份** trimmed 原文。
        match plan::parse_plan(&raw, &self.allow, assistant) {
            Ok(plan) => {
                self.stats.plans.fetch_add(1, Ordering::Relaxed);
                self.stats.last_reason.store(0, Ordering::Relaxed);
                self.stats
                    .last_structured
                    .store(if reply.structured { 1 } else { 2 }, Ordering::Relaxed);
                if plan.is_noop() {
                    self.stats.noops.fetch_add(1, Ordering::Relaxed);
                }
                let has_text = match &plan.segments {
                    Some(segments) => !segments.is_empty(),
                    None => plan.speak.is_some(),
                };
                if has_text {
                    self.stats.speak_turns.fetch_add(1, Ordering::Relaxed);
                }
                if !plan.cues.is_empty() {
                    self.stats.cue_turns.fetch_add(1, Ordering::Relaxed);
                }
                // 宽容警告（丢键 / 丢条）逐条进日志：**不含正文**，id 可以带。
                for warning in &plan.warnings {
                    tracing::warn!(
                        target: "performance",
                        code = warning.code(),
                        "{}",
                        warning.message()
                    );
                }
                // 成功一份 JSON 摘要（**不打全文**、绝无密钥）。
                tracing::info!(
                    target: "performance",
                    structured = reply.structured,
                    "performance plan ok：{}",
                    plan.summary()
                );
                // v1：segments 原样交给引擎**逐段**走 clean_for_tts（D22/D23）；
                // v0：speak 在这里同走确定性清洗（只拆标记、不改句界）。
                let (speak, segments) = match &plan.segments {
                    Some(segments) => (None, Some(segments.clone())),
                    None => (clean_speak(plan.speak.as_deref()), None),
                };
                Resolution {
                    speak,
                    segments,
                    cues: plan.cues,
                    reason: FallbackReason::None,
                    structured: Some(reply.structured),
                }
            }
            Err(e) => {
                self.stats.fallbacks.fetch_add(1, Ordering::Relaxed);
                self.stats.last_reason.store(3, Ordering::Relaxed);
                tracing::warn!(
                    target: "performance",
                    code = e.code(),
                    "{}（静默回退规则层）",
                    e.message()
                );
                self.fallback(assistant, FallbackReason::InvalidPlan)
            }
        }
    }

    /// 回退：`speak=clean_for_tts(原文)` + 规则 cue。
    fn fallback(&self, assistant: &str, reason: FallbackReason) -> Resolution {
        // 口径写死：**每一次没用上表演层 JSON 的轮次都计入 fallbacks**（含关闸）。
        // 想区分「关闸」与「开了但失败」看 [PerformanceStats::last_fallback] 的原因码。
        self.stats.fallbacks.fetch_add(1, Ordering::Relaxed);
        self.stats
            .last_reason
            .store(reason.as_u8(), Ordering::Relaxed);
        if reason.is_fallback() {
            tracing::warn!(
                target: "performance",
                code = reason.code(),
                "表演层回退：segments=[clean_for_tts(原文)] + 规则 cue（v0 回退口径）"
            );
        }
        let speak = clean_speak(Some(assistant));
        let cues = self.rule.as_ref().map(|f| f(assistant)).unwrap_or_default();
        Resolution {
            speak,
            segments: None,
            cues,
            reason,
            structured: None,
        }
    }
}

/// `clean_for_tts` + 空串归一成 `None`。
fn clean_speak(speak: Option<&str>) -> Option<String> {
    let raw = speak?;
    let cleaned = crate::dialogue::clean_for_tts(raw);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// host 装配结果：运行时 + 「开了但没接上」的原因（可观察 degraded）。
pub struct PerformanceSetup {
    /// `None` = 表演层关闸（引擎走既有流式路径）。
    pub runtime: Option<Arc<PerformanceRuntime>>,
    /// `Some(reason)` = 开了但缺端点 / 缺模型 / URL 非法（仍装配，每轮回退）。
    /// 原因**不含密钥**，只写日志与状态面。
    pub note: Option<String>,
}

impl PerformanceSetup {
    /// 关闸：与「从来没有表演层」逐字一致。
    pub fn disabled() -> Self {
        Self {
            runtime: None,
            note: None,
        }
    }
}

/// 按配置装配（host 唯一入口）。
///
/// 1. `enabled=false` → `None`（既有流式路径）；
/// 2. 开了但 `base_url` / `model` 为空或 URL 非法 → 装配一个
///    [DisabledPerformance] 运行时 + `note`（每轮走确定性回退，degraded 可见）；
/// 3. 配齐 → [OpenAiPerformanceClient]（密钥经 [crate::secrets::lookup]）。
pub fn assemble(
    settings: &crate::settings::PerformanceSettings,
    allow: Vec<String>,
    rule: Option<RuleFallback>,
) -> PerformanceSetup {
    assemble_with(settings, allow, rule, &crate::secrets::lookup)
}

/// 注入式装配（M1R4R）：热重载用候选 .env 快照解析 `api_key_env`。
pub fn assemble_with(
    settings: &crate::settings::PerformanceSettings,
    allow: Vec<String>,
    rule: Option<RuleFallback>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> PerformanceSetup {
    if !settings.enabled {
        return PerformanceSetup::disabled();
    }
    let timeout_ms = settings.effective_timeout_ms();
    let mode = StructuredMode::parse(&settings.structured);
    let api_key_env = settings.api_key_env.as_deref().unwrap_or("");
    match OpenAiPerformanceClient::new_with_lookup(
        &settings.base_url,
        &settings.model,
        api_key_env,
        timeout_ms,
        mode,
        &allow,
        lookup,
    ) {
        Ok(client) => {
            let note = if client.has_api_key() || api_key_env.trim().is_empty() {
                None
            } else {
                Some(format!(
                    "performance.api_key_env={} 在 .env / 进程环境里查不到值：请求不带 Authorization",
                    api_key_env.trim()
                ))
            };
            let runtime = PerformanceRuntime::new(Box::new(client), allow, timeout_ms, mode, rule);
            PerformanceSetup {
                runtime: Some(Arc::new(runtime)),
                note,
            }
        }
        Err(reason) => {
            let runtime = PerformanceRuntime::new(
                Box::new(DisabledPerformance),
                allow,
                timeout_ms,
                mode,
                rule,
            );
            PerformanceSetup {
                runtime: Some(Arc::new(runtime)),
                note: Some(format!("{reason}（每轮回退到确定性规则层）")),
            }
        }
    }
}
