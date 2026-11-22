//! Supervisor 运行时槽位（D-P0C，2026-08-29）。
//!
//! # 背景
//!
//! 原 `ServerContext::supervisor: Option<Arc<SupervisorHandle>>` 是一次性
//! 注入模型——`cli_entry::run_web_mode` 启动时若配置可解析就
//! `with_supervisor`；否则 `None` 永久保持。这意味着：
//!
//! - **首次配置闭环**断裂：用户从无配置启动 → 填表 → PATCH 保存成功
//!   → 旧 `request_reload` 因 `None` no-op → 前端误报「已热重载」→ 实
//!   际 `POST /api/v1/chat` 回 503。
//!
//! # 设计（D-P0C）
//!
//! 用 [`SupervisorSlot`] 封装 `Arc<RwLock<Option<Arc<SupervisorHandle>>>>`，
//! 提供四个核心 API：
//!
//! - [`SupervisorSlot::set`]：启动期一次性注入（`with_supervisor`）——
//!   写锁短暂持锁；
//! - [`SupervisorSlot::try_get`]：handler 读路径（chat / status / reload）
//!   借出 Arc 克隆，**不**长期持锁；
//! - [`SupervisorSlot::ensure_after_patch`]：**新**——PATCH 200 写盘成功后
//!   调用，槽位空时动态创建 supervisor 注入槽位 + 注入 epoch 读源；返
//!   回 [`ApplyStatus`] 让 dispatch 写进响应 body；
//! - [`SupervisorSlot::take`]：cli_entry 退出时回收线程（quit + join）。
//!
//! # 并发模型
//!
//! - **读路径**频繁（每个 HTTP request 都查 `try_get`）：用 `RwLock::read`
//!   允许多 handler 并发借 Arc；锁释放后 Arc 仍存活（独立 clone）；
//! - **写路径**稀少（启动注入 / 动态装配 / 退出回收）：`RwLock::write`
//!   短暂持锁；
//! - **锁毒化**（poisoned）走 `ok().and_then(...)` 静默降级——handler 不
//!   因此崩盘（status 端点**始终**可用，§1.1 红线）。
//!
//! # 失败语义
//!
//! `ensure_after_patch` 失败路径：
//! - 配置不可解析（URL 缺失 / env 名非法 / TOML 解析失败）→ 返回
//!   `ApplyStatus::RestartRequired`；前端文案「已保存，需重启生效」；
//! - 槽位空 + 没有任何配置文件（用户**首次**填表路径）→ 同上
//!   `RestartRequired`（写盘后 build_web_supervisor 才看到配置，但配置
//!   仍可能不完整）。

use std::sync::{Arc, RwLock};

use crate::supervisor::{ModEventSink, SupervisorHandle};
use crate::web_api::app_routes::StatusContext;
use crate::web_api::dto::ApplyStatus;
use crate::web_api::ws;

/// 等热重载结果的上限（S-001，2026-10-16）。
///
/// 空闲态的热重载只是「读一次 toml + 建一个 reqwest client」，毫秒级；250ms
/// 足够覆盖它，又不至于把单线程的 HTTP 请求循环占住太久。**超时 = 没等到**，
/// 按 `Queued` 如实回报（已排队 ≠ 已生效）。
const RELOAD_REPORT_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// Supervisor 运行时槽位。`Clone` 廉价（`Arc` clone，所有内部 handler
/// 都持同一份槽位）。
#[derive(Clone)]
pub struct SupervisorSlot {
    inner: Arc<RwLock<Option<Arc<SupervisorHandle>>>>,
}

impl SupervisorSlot {
    /// 构造空槽位（`None`）。
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RwLock::new(None)),
        }
    }

    /// 启动期注入（`with_supervisor` 路径）。写锁短暂持锁。
    pub fn set(&self, handle: Arc<SupervisorHandle>) {
        if let Ok(mut g) = self.inner.write() {
            *g = Some(handle);
        }
    }

    /// 读路径：从槽位借出当前 supervisor 句柄的 Arc 克隆。
    ///
    /// 读锁短暂持锁即释放——返回的 `Arc` 是独立引用，调用方可以在锁
    /// 释放后继续用。所有需要「读当前句柄」的路径（chat / status /
    /// dispatch）都走这里。
    pub fn try_get(&self) -> Option<Arc<SupervisorHandle>> {
        self.inner.read().ok().and_then(|g| g.clone())
    }

    /// **D-P0C 核心**：PATCH 200 写盘成功后由 dispatch 调用——动态装配
    /// supervisor。
    ///
    /// 行为：
    /// 1. **槽位非空** → 已存在 supervisor：触发 `reload()` 并**等它的结果**
    ///    （S-001，2026-10-16）——成功 = [`ApplyStatus::Applied`]（与原语义一致）；
    ///    失败 = [`ApplyStatus::ReloadFailed`]（引擎仍是旧配置）；在飞一轮没等到
    ///    结果 = [`ApplyStatus::Queued`]（已排队，不是已生效）；
    /// 2. **槽位空 + 配置可解析** → 调用
    ///    `cli_entry::build_web_supervisor` 动态创建；成功 → 注入槽位
    ///    + 注入 epoch 读源到 `status_ctx`：返回 [`ApplyStatus::Applied`]；
    /// 3. **槽位空 + 配置不可解析**（URL 缺失 / env 名非法 / 解析失败）
    ///    → 槽位保持空；返回 [`ApplyStatus::RestartRequired`]；前端显
    ///    示「已保存，需重启生效」（与「本应自动热重载却卡 503」的失
    ///    败模式对齐——用户能区分「保存成功但需重启」与「保存失败」）。
    /// 4. **槽位空 + 没有配置文件**（用户从无配置启动）→ 同 3 的
    ///    `RestartRequired` 语义（首次装配失败）。
    ///
    /// 调用方必须**先**写盘成功（PATCH 200）**再**调本函数——不要在
    /// IO 错误路径上误触发。
    #[allow(clippy::too_many_arguments)]
    pub fn ensure_after_patch(
        &self,
        config_path: &str,
        broadcaster: ws::Broadcaster,
        status_ctx: Arc<StatusContext>,
        mod_registry: std::sync::Arc<std::sync::Mutex<crate::mod_registry::ModRegistry>>,
        frontend_events: std::sync::Arc<live2d_ai_mod_system::FrontendEventHub>,
        playback_gate: std::sync::Arc<crate::web_api::playback_gate::PlaybackGate>,
        // M1R：动态装配成功后把 Playback 读数装进**晚绑定持有者**——
        // HostChannels 的 playback 能力从它现取，Mod 因此拿到完整能力
        //（旧实现把这里返回的 ModPlayback 直接丢弃，动态装配后
        //  Mod 的 playback 永远是启动期的空实现）。
        playback_source: crate::web_api::mod_capabilities::PlaybackSource,
    ) -> ApplyStatus {
        if let Some(existing) = self.try_get() {
            // M1R2：槽位已有 supervisor（PATCH 只触发热重载）时，旧桌宠桥的
            // ASR key 也要随**最新配置**刷新——句柄不变，say 闭包按同一句柄
            // 重建（与启动期等价）。不刷新的话，启动后才配置的 ASR key 永远
            // 到不了宠物窗。
            refresh_pet_host(&existing, &status_ctx.settings_snapshot());
            // S-001（2026-10-16）：从前这里无条件 `reload(); return Applied`——
            // 「槽位非空」被当成了「装上了」。热重载失败时引擎仍在用旧配置，
            // 界面却写「已保存并生效」（FINDINGS.md S-001）。现在按**真实结果**回报：
            // 成功路径（Applied）一字未改，失败/延后各有诚实的取值。
            return match existing.reload_reported(RELOAD_REPORT_WAIT) {
                Some(Ok(())) => ApplyStatus::Applied,
                Some(Err(e)) => {
                    tracing::warn!(error = %e, "热重载失败：这次保存没有生效（界面按未生效回报）");
                    ApplyStatus::ReloadFailed
                }
                // 在飞一轮：reload 会延后到该轮收口（既有 reload_pending 兜底）。
                // 没拿到结果就不许说已生效。
                None => ApplyStatus::Queued,
            };
        }
        // 槽位空：动态装配。**Mod 事件桥（d2）**：动态装配路径的 supervisor
        // 直接捕获 `mod_registry`。sink 与启动路径**共用同一个工厂**
        //（`TurnPrompt` 同步投递 → 记忆/人设同轮生效），避免两条路径时序分叉。
        let mod_events: Option<ModEventSink> =
            Some(crate::mod_registry::mod_event_sink(mod_registry.clone()));
        // 思考闸门同样从设置快照实时读（动态装配路径与启动路径同源）。
        let status_for_reasoning = status_ctx.clone();
        let reasoning_gate: crate::web_api::cli_entry::ReasoningGate = Arc::new(move || {
            status_for_reasoning
                .settings_snapshot()
                .llm
                .effective_show_reasoning()
        });
        match crate::web_api::cli_entry::build_web_supervisor(
            config_path,
            broadcaster,
            mod_events,
            reasoning_gate,
            frontend_events,
            playback_gate,
        ) {
            Ok((handle, playback)) => {
                // M1R：Playback 读数进晚绑定持有者（say / session_prompts 走
                // 槽位闭包，本就晚绑定）——动态装配后 Mod 能力补齐。
                playback_source.set(playback);
                // P1WS-1 同步：注入 epoch 读源到 StatusContext（首次装配
                // 路径与 `cli_entry` 启动路径同源；保证 `/api/v1/app/status`
                // 读到的 `current_epoch` 真实而非默认 0）。
                let handle_for_epoch = Arc::clone(&handle);
                status_ctx.set_epoch_source(Box::new(move || handle_for_epoch.current_epoch()));
                // 2026-09-22：表演层计数读源（与 cli_entry 启动路径同源）。
                let handle_for_perf = Arc::clone(&handle);
                status_ctx
                    .set_performance_source(Box::new(move || handle_for_perf.performance_stats()));
                // M1R2：旧桌宠桥晚绑定收口——动态装配成功后**重装** pet
                // host（启动时无配置 → 桥里是启动期的 `None`，到此被替换）。
                // 右键菜单的 pet_say、宠物窗的 ASR key 立即可用，无需重启。
                refresh_pet_host(&handle, &status_ctx.settings_snapshot());
                self.set(handle);
                ApplyStatus::Applied
            }
            Err(_e) => {
                // 配置不完整 / 解析失败 → 不阻断 PATCH 200，但前端需
                // 知「需重启 / 修配置」才能对话；返回 RestartRequired。
                ApplyStatus::RestartRequired
            }
        }
    }

    /// 退出时取走槽位（`Option::take`）。返回的 `Arc` 由 cli_entry 走
    /// `reclaim_supervisor` 走 quit + join。**找不到** = 未装配（早期
    /// 启动失败 / 一直纯控制平面），直接返回 `None`。
    pub fn take(&self) -> Option<Arc<SupervisorHandle>> {
        self.inner.write().ok().and_then(|mut g| g.take())
    }

    /// **测试专用**：交出内部锁的 Arc，让测试能对**这把锁本身**注入毒化。
    ///
    /// F-0002-02：旧测试毒化的是一个类型完全不同的新建锁，与槽位无关 ⇒
    /// 断言恒真。生产代码不得使用。
    #[cfg(test)]
    fn inner_arc(&self) -> Arc<RwLock<Option<Arc<SupervisorHandle>>>> {
        Arc::clone(&self.inner)
    }
}

impl Default for SupervisorSlot {
    fn default() -> Self {
        Self::new()
    }
}

/// 旧桌宠桥的统一刷新入口（M1R3 抽取；三条路径共用）：
/// - PATCH 动态装配（[`SupervisorSlot::ensure_after_patch`] 空槽分支）；
/// - PATCH 热重载（同函数非空分支）；
/// - file-watcher 外部修改配置（`cli_entry` 的 host-refresh 钩子）。
///
/// pet_say 按当前 supervisor 句柄重建，ASR key 从**最新设置快照**解析
///（用户手改 `.env` 后无需重启即可用）。
pub(crate) fn refresh_pet_host(
    sup: &Arc<SupervisorHandle>,
    settings: &live2d_ai_runtime::AppSettings,
) {
    let sup_for_pet = Arc::clone(sup);
    crate::desk_pet::bridge::install_host(
        Some(
            std::sync::Arc::new(move |text: String| sup_for_pet.say(text))
                as crate::desk_pet::bridge::SayFn,
        ),
        crate::web_api::voice_asr::asr_key(settings),
    );
}

/// M1R3：file-watcher 用的宿主刷新钩子（`cli_entry` 装配；内部走
/// [`refresh_pet_host`]）——外部修改配置触发的 reload 成功后刷新桌宠桥。
pub(crate) fn pet_host_refresh_hook(
    status_ctx: &Arc<StatusContext>,
) -> crate::web_api::file_watcher::HostRefreshHook {
    let status_ctx = Arc::clone(status_ctx);
    Box::new(move |sup: &Arc<SupervisorHandle>| {
        refresh_pet_host(sup, &status_ctx.settings_snapshot());
    })
}

// ---------------------------------------------------------------------------
// M1R（desk-pet 拆分）：经槽位**晚绑定**的会话能力门面。
// ---------------------------------------------------------------------------

/// 把 [`SupervisorSlot`] 包成 [`ModSessionPrompts`]：每次调用现取当前
/// supervisor 的会话作用域表。
///
/// 为什么需要它：HostChannels 在 ModRegistry 构造时注入，而 supervisor
/// 可能晚于 registry 存在（无配置启动 → PATCH 动态装配）。旧实现把
/// `session_scopes().as_mod_prompts()` 在启动时**静态捕获**，动态装配后
/// Mod 拿到的还是那张空表的门面。这里逐方法现取，supervisor 换代后
/// Mod 自动看到新表；无 supervisor 时如实 `enabled()==false`
///（与 [`NoSessionPrompts`] 同一条纪律，不假装可用）。
pub(crate) struct SlotSessionPrompts {
    slot: SupervisorSlot,
}

impl SupervisorSlot {
    /// 包装成注入给 Mod 的会话能力（晚绑定，见 [`SlotSessionPrompts`]）。
    pub(crate) fn mod_session_prompts(&self) -> live2d_ai_mod_system::ModSessionPrompts {
        live2d_ai_mod_system::ModSessionPrompts::new(SlotSessionPrompts { slot: self.clone() })
    }
}

impl live2d_ai_mod_system::SessionPromptSink for SlotSessionPrompts {
    fn enabled(&self) -> bool {
        self.slot.try_get().is_some()
    }
    fn get(&self, session: &str) -> Option<String> {
        self.slot
            .try_get()
            .and_then(|h| h.session_scopes().get(session))
    }
    fn set(&self, session: &str, prompt: &str) {
        if let Some(h) = self.slot.try_get() {
            h.session_scopes().set(session, prompt);
        }
    }
    fn set_owned(&self, owner: &str, session: &str, prompt: &str) {
        if let Some(h) = self.slot.try_get() {
            h.session_scopes().set_owned(owner, session, prompt);
        }
    }
    fn clear_owned(&self, owner: &str, session: &str) -> bool {
        self.slot
            .try_get()
            .is_some_and(|h| h.session_scopes().clear_owned(owner, session))
    }
    fn clear_owner(&self, owner: &str) {
        if let Some(h) = self.slot.try_get() {
            h.session_scopes().clear_owner(owner);
        }
    }
    fn clear(&self, session: &str) -> bool {
        self.slot
            .try_get()
            .is_some_and(|h| h.session_scopes().clear(session))
    }
    fn clear_all(&self) {
        if let Some(h) = self.slot.try_get() {
            h.session_scopes().clear_all();
        }
    }
    fn sessions(&self) -> Vec<String> {
        self.slot
            .try_get()
            .map(|h| h.session_scopes().sessions())
            .unwrap_or_default()
    }
    fn active(&self) -> Option<String> {
        self.slot
            .try_get()
            .and_then(|h| h.session_scopes().active())
    }
    fn set_active(&self, session: Option<&str>) {
        if let Some(h) = self.slot.try_get() {
            h.session_scopes().set_active(session);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 槽位基础：空 → set → try_get → take → 二次 take = None。
    ///
    /// 2026-10-06（F-0002-02）：旧实现只断言「新槽位空 / 空槽位 take=None」——
    /// 测试名承诺的 set / try_get / take 三条**一条都没验**。现在真走一遍。
    #[test]
    fn slot_lifecycle_set_get_take() {
        let slot = SupervisorSlot::new();
        assert!(slot.try_get().is_none(), "新槽位应空");
        assert!(slot.take().is_none(), "空槽位 take = None");

        let handle = test_handle();
        slot.set(Arc::clone(&handle));
        let got = slot.try_get().expect("set 之后 try_get 必须借出");
        assert!(
            Arc::ptr_eq(&got, &handle),
            "try_get 借出的必须是同一个 handle"
        );

        let taken = slot.take().expect("take 必须取走 set 进去的那个");
        assert!(
            Arc::ptr_eq(&taken, &handle),
            "take 出来的必须是同一个 handle"
        );
        assert!(slot.try_get().is_none(), "take 之后槽位回到空");
        assert!(slot.take().is_none(), "二次 take = None");
    }

    /// 锁毒化降级：毒化**槽位自己的锁**后，读 / 写 / 拿都不得 panic。
    ///
    /// 2026-10-06（F-0002-02）：旧测试构造的是一个 RwLock<Option<Arc<()>>> 且
    /// 毒化它，然后 SupervisorSlot::new() 造了一把**全新未毒化**的锁 —— 断言
    /// 「try_get 返回 None」与毒化无关（把 try_get 改成 unlocked() 同样绿）。
    /// 现在先钉住「这把锁真的被毒化了」，再验降级语义（读=None、写=no-op）。
    #[test]
    fn slot_poisoned_degrades_without_panic() {
        let slot = SupervisorSlot::new();
        let inner = slot.inner_arc();
        let _ = std::thread::spawn(move || {
            let _guard = inner.write().expect("fresh lock");
            panic!("故意 panic：毒化 SupervisorSlot 自己的锁");
        })
        .join();
        assert!(
            slot.inner_arc().is_poisoned(),
            "前提不成立：这把锁没被毒化，后面的断言就是空转"
        );

        assert!(
            slot.try_get().is_none(),
            "毒化时读路径降级为 None，不 panic"
        );
        slot.set(test_handle()); // 毒化时写路径 = no-op（不得 panic）
        assert!(slot.try_get().is_none(), "毒化时 set 是 no-op：读仍为 None");
        assert!(slot.take().is_none(), "毒化时 take = None，不 panic");
    }
    /// S-001（2026-10-16）：「保存成功」与「引擎装上」是两件事。
    ///
    /// 热重载失败时 `ensure_after_patch` **不得**回 `Applied`——那正是界面写
    /// 「已保存并生效」的唯一来源。这里用一份语法错的配置走真实的失败路径。
    #[test]
    fn ensure_after_patch_reports_a_failed_reload() {
        let path = std::env::temp_dir().join(format!("l2d-slot-s001-{}.toml", std::process::id()));
        std::fs::write(&path, "llm = [这不是 toml").expect("写坏配置");
        let path_str = path.to_string_lossy().into_owned();

        let slot = SupervisorSlot::new();
        let handle = test_handle_at(&path_str);
        // 先同步等一次，确认 supervisor 线程已经进了空闲 select——
        // 否则下面那次 250ms 的等待量的是「线程起没起来」，不是本次断言。
        let warm = handle.reload_reported(std::time::Duration::from_secs(5));
        assert!(
            matches!(warm, Some(Err(_))),
            "坏配置必须回报失败，got {warm:?}"
        );
        slot.set(handle);

        let status = slot.ensure_after_patch(
            &path_str,
            ws::Broadcaster::new(),
            Arc::new(StatusContext::new(
                live2d_ai_runtime::AppSettings::default(),
                path_str.clone(),
                None,
            )),
            Arc::new(std::sync::Mutex::new(
                crate::mod_registry::ModRegistry::new(NO_MODS, &serde_json::json!({})),
            )),
            // M1：动态装配路径的两个新入参（本用例走既有 handle 分支，
            // hub / gate 不会被触碰，给共享的空实例即可）。
            std::sync::Arc::new(live2d_ai_mod_system::FrontendEventHub::new()),
            std::sync::Arc::new(crate::web_api::playback_gate::PlaybackGate::new()),
            // M1R：空 PlaybackSource（本用例不触动态装配成功分支）。
            crate::web_api::mod_capabilities::PlaybackSource::new(),
        );
        assert_eq!(
            status,
            ApplyStatus::ReloadFailed,
            "热重载失败必须如实回报：引擎仍是旧配置"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// 空工厂表（本测试只需要一个能构造的 `ModRegistry`，不启用任何 Mod）。
    static NO_MODS: &[&dyn live2d_ai_mod_system::ModFactory] = &[];

    /// 指到 `config_path` 的真实 supervisor（与 [`test_handle`] 同形，只多一个路径）。
    fn test_handle_at(config_path: &str) -> Arc<SupervisorHandle> {
        let client = live2d_ai_runtime::OpenAiClient::new(
            live2d_ai_runtime::LlmConfig::new("http://127.0.0.1:1/v1", "m"),
            live2d_ai_runtime::TtsConfig::new("http://127.0.0.1:2/v1", "alloy"),
        )
        .expect("client");
        Arc::new(crate::supervisor::spawn_supervisor(
            crate::supervisor::SupervisorConfig {
                client,
                conversation: live2d_ai_runtime::ConversationConfig::new("人设"),
                capabilities: live2d_ai_core::ModelCapabilities::all(),
                audio: None,
                config_path: Some(config_path.to_string()),
                mod_events: None,
            },
            |_ev| {},
        ))
    }

    /// 测试专用 helper：构造一个 fake `SupervisorHandle`（绕过真实
    /// `spawn_supervisor`，仅用于槽位 API 边界检查）。
    ///
    /// **实现**：把一个永远不会跑 supervisor 线程的 `Arc` 假扮——`Arc`
    /// 是引用计数包装；只要**不**调用 `handle.say/quit/join` 等
    /// channel-backed 方法就安全。但本 helper **不**直接构造真
    /// `SupervisorHandle`（字段私有）——所以 `set` 路径要走 try_get /
    /// take 时**不**调用 `set(test_handle())`，仅当锁可用时设置。
    fn test_handle() -> Arc<SupervisorHandle> {
        // 用 `spawn_supervisor` 真实构造（指向不可达端点，线程很快 idle；
        // 测试结束 `drop` 时由 `Arc::drop` → `quit` + `join` 自动清理）。
        let client = live2d_ai_runtime::OpenAiClient::new(
            live2d_ai_runtime::LlmConfig::new("http://127.0.0.1:1/v1", "m"),
            live2d_ai_runtime::TtsConfig::new("http://127.0.0.1:2/v1", "alloy"),
        )
        .expect("client");
        Arc::new(crate::supervisor::spawn_supervisor(
            crate::supervisor::SupervisorConfig {
                client,
                conversation: live2d_ai_runtime::ConversationConfig::new("人设"),
                capabilities: live2d_ai_core::ModelCapabilities::all(),
                audio: None,
                config_path: None,
                mod_events: None,
            },
            |_ev| {},
        ))
    }
}
