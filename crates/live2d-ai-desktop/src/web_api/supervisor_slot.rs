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
        native_volume: Arc<crate::audio::native_volume::NativeVolume>,
        // M1R：动态装配成功后把 Playback 读数装进**晚绑定持有者**——
        // HostChannels 的 playback 能力从它现取，Mod 因此拿到完整能力
        //（旧实现把这里返回的 ModPlayback 直接丢弃，动态装配后
        //  Mod 的 playback 永远是启动期的空实现）。
        playback_source: crate::web_api::mod_capabilities::PlaybackSource,
        stop: Arc<std::sync::atomic::AtomicBool>,
    ) -> ApplyStatus {
        if let Some(existing) = self.try_get() {
            // M1R4R：**先拿结果，再决定展示/刷桥**。旧实现在 reload 结果之前
            // 就 refresh_pet_host（旧实现还 refresh 设置快照）——reload 失败时
            // 会变成 engine=A / Status/HOST=B。
            let (gen_id, outcome) = existing.reload_reported_gen(RELOAD_REPORT_WAIT);
            return match outcome {
                Some(Ok(())) => {
                    // 安装**引擎刚用上的同一份** AppSettings（不二次读盘），
                    // 快照成功后再刷宿主旁路缓存。
                    let installed = existing
                        .last_reloaded_settings()
                        .unwrap_or_else(|| status_ctx.settings_snapshot());
                    status_ctx.install_from_reload(installed.clone());
                    refresh_host_bridges(&existing, &installed);
                    ApplyStatus::Applied
                }
                Some(Err(e)) => {
                    tracing::warn!(error = %e, "热重载失败：这次保存没有生效（界面按未生效回报）");
                    ApplyStatus::ReloadFailed
                }
                // 在飞一轮：reload 延后到该轮收口。没拿到结果不许说已生效，
                // 也不刷快照/桥——但必须登记**本代**的后续收口：PATCH/PUT 之后
                // 没有别的观察者，否则引擎换代而 Status/HOST 永远停在旧代。
                None => {
                    on_reload_timeout(gen_id, Arc::clone(&existing), Arc::clone(&status_ctx), stop)
                }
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
            native_volume,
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
                // 动态装配是「从无引擎 → 有引擎」：此刻 engine 就是按磁盘
                // 刚构建出来的，设置快照同步到同一份磁盘内容不会产生分代
                // （旧实现由 dispatch 无条件 refresh；现在收口在这条成功分支）。
                if status_ctx.refresh_from_disk(config_path).is_ok() {
                    tracing::debug!(path = config_path, "动态装配后设置快照已同步磁盘");
                }
                // M1R2：旧桌宠桥晚绑定收口——动态装配成功后**重装** pet
                // host（启动时无配置 → 桥里是启动期的 `None`，到此被替换）。
                refresh_host_bridges(&handle, &status_ctx.settings_snapshot());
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
/// reload 等待超时（Queued）时的统一入口：登记本代后续收口并如实回报。
///
/// 单独成函数是为了让「Queued → 延迟收口」这条**生产分支**可测（测试直接
/// 调用它，而不是复制 spawn 逻辑）。
fn on_reload_timeout(
    gen_id: u64,
    handle: Arc<SupervisorHandle>,
    status_ctx: Arc<StatusContext>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) -> ApplyStatus {
    spawn_settlement_followup(gen_id, handle, status_ctx, stop);
    ApplyStatus::Queued
}

/// queued 请求的**有界后续收口**（M1R4R-4）。
///
/// 三条硬约束：
/// - **按代**取 settings（`reload_settings_for(gen)`），不得用「最新一代」冒充；
/// - 线程只持 **Weak**：宿主拆除后 upgrade 失败即退出，既不延长 supervisor
///   生命周期，也不会在 stop 后安装 Status / 刷 HOST；
/// - 同一代**去重**：重复 queued 只允许一个 follow-up。
fn spawn_settlement_followup(
    gen_id: u64,
    handle: Arc<SupervisorHandle>,
    status_ctx: Arc<StatusContext>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) {
    if !handle.begin_settlement_followup(gen_id) {
        tracing::debug!(target: "web_api", gen_id, "该代已有收口等待者，跳过重复登记");
        return;
    }
    let weak = Arc::downgrade(&handle);
    std::thread::Builder::new()
        .name("reload-settle-followup".to_string())
        .spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
            loop {
                // 显式停止状态优先（生产还有其他强引用：StatusContext 的
                // epoch/performance 闭包、桌宠桥的 say 闭包——Weak 不能证明 stop）。
                if stop.load(std::sync::atomic::Ordering::SeqCst) {
                    tracing::debug!(target: "web_api", gen_id, "stop 已置位：follow-up 退出");
                    if let Some(h) = weak.upgrade() {
                        h.end_settlement_followup(gen_id);
                    }
                    return;
                }
                // stop / 宿主拆除：不再等待，也不产生任何副作用。
                let Some(handle) = weak.upgrade() else {
                    tracing::debug!(target: "web_api", gen_id, "宿主已拆除：follow-up 退出");
                    return;
                };
                if handle.reload_completed_generation() >= gen_id {
                    match handle.reload_outcome_for(gen_id) {
                        Some(Ok(())) => {
                            if stop.load(std::sync::atomic::Ordering::SeqCst) {
                                h_end(&handle, gen_id);
                                return;
                            }
                            if let Some(settings) = handle.reload_settings_for(gen_id) {
                                // 安装前再确认 stop 未置位（Weak 之外还要显式状态）。
                                status_ctx.install_from_reload(settings.clone());
                                refresh_host_bridges(&handle, &settings);
                                #[cfg(test)]
                                FOLLOWUP_SETTLED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                tracing::info!(
                                    target: "web_api",
                                    gen_id,
                                    "queued reload 已落定：Status/HOST 收口到**本代**"
                                );
                            } else {
                                tracing::warn!(
                                    target: "web_api",
                                    gen_id,
                                    "queued reload 成功但缺少本代 settings：跳过收口"
                                );
                            }
                        }
                        Some(Err(e)) => {
                            tracing::warn!(
                                target: "web_api",
                                gen_id,
                                error = %e,
                                "queued reload 最终失败：保持旧代（Status/HOST 不刷新）"
                            );
                        }
                        None => {
                            tracing::warn!(
                                target: "web_api",
                                gen_id,
                                "queued reload 结果已出保留窗：跳过后续收口"
                            );
                        }
                    }
                    handle.end_settlement_followup(gen_id);
                    return;
                }
                if std::time::Instant::now() >= deadline {
                    tracing::warn!(
                        target: "web_api",
                        gen_id,
                        "queued reload 120s 内未落定：放弃后续收口（Status/HOST 保持旧代）"
                    );
                    handle.end_settlement_followup(gen_id);
                    return;
                }
                drop(handle); // 每轮只短暂 upgrade
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        })
        .ok();
}

/// 仅测试：follow-up **成功收口**次数（安装 Status + 刷 HOST 的同一代码块）。
/// 用专用计数而不是给 `refresh_pet_host` 加全局计数——后者会被其它并行测试
/// 的 Applied 路径污染。
#[cfg(test)]
pub(crate) static FOLLOWUP_SETTLED: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

fn h_end(handle: &Arc<SupervisorHandle>, gen_id: u64) {
    handle.end_settlement_followup(gen_id);
}

/// reload 收口时的宿主侧副作用（**S6 起不再有桌宠桥**）。
///
/// 迁移前这里叫 `refresh_pet_host`，正文是给桌面窗的桥重装 say 出口与 ASR
/// 密钥。桌宠搬走后桥不存在了，但**这个调用点仍然有意义**：它标记「本次
/// reload 的 Status 快照已收口到本代」，是 `FOLLOWUP_SETTLED` 与技术日志的
/// 落点。所以保留调用点、去掉桌宠正文，而不是把整条收口逻辑删掉。
///
/// `settings` 参数保留：调用方手里正好有「引擎刚用上的那一份」，日后若有
/// 其它晚绑定消费者要用，不必回去重读磁盘。
pub(crate) fn refresh_host_bridges(
    _sup: &Arc<SupervisorHandle>,
    _settings: &live2d_ai_runtime::AppSettings,
) {
    // S6：原 `crate::desk_pet::bridge::install_host(...)` 已删除。
    // Mod 能力经 `HostChannels` 晚绑定现取，不再需要「reload 后重装某个
    // 具体 Mod 的桥」这一步——那是桌宠独有耦合的残留。
}

/// file-watcher 用的宿主刷新钩子（`cli_entry` 装配；内部走
/// [`refresh_host_bridges`]）——外部修改配置触发的 reload 成功后收口。
pub(crate) fn host_refresh_hook(
    status_ctx: &Arc<StatusContext>,
) -> crate::web_api::file_watcher::HostRefreshHook {
    let status_ctx = Arc::clone(status_ctx);
    Box::new(move |sup: &Arc<SupervisorHandle>| {
        refresh_host_bridges(sup, &status_ctx.settings_snapshot());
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
    fn contributions(&self, session: &str) -> Vec<(String, String)> {
        self.slot
            .try_get()
            .map(|host| host.session_scopes().contributions(session))
            .unwrap_or_default()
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
#[path = "supervisor_slot_tests.rs"]
mod tests;
