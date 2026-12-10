//! Mod 事件管道：事件投递、有界 worker、host 事件 sink、`mods.json` 解析/合并。
//!
//! 从 `mod_registry.rs` 拆出（该文件 1438 行，越 code-stats 的 >1000 棘轮档）。
//! 类型与常量在父模块 `crate::mod_registry`；`ModRegistry` 的其它方法面在
//! `super::registry`。私有项按 `pub(super)` 开放给兄弟模块，不改对外 API。

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::*;

impl ModRegistry {
    /// 投递事件到 worker（有界；满则丢弃计数，不阻塞）。
    ///
    /// `session` 是 L1 基座加上的**会话 id**（`None` = 不带会话）；worker 会把它
    /// 经 `ModRuntime::on_scoped_event` 交给**订阅了该 topic** 的 Mod（P1.5）。
    pub fn dispatch_event(
        &self,
        topic: ModEventTopic,
        payload: &str,
        session: Option<&str>,
    ) -> bool {
        self.send_event(topic, payload, session, None)
    }

    /// **同步投递**：入队后等 worker 处理完这条事件再返回。
    ///
    /// 只给 turn 提交点的 `TurnPrompt` 用（[`crate::mod_registry::mod_event_sink`]
    /// 是唯一调用方）：它是唯一「Mod 刚写完、本轮请求体马上就要读到」的话题。
    ///
    /// 为什么不能靠「先发事件、再读表」的调序：`dispatch_event` 是 `try_send`，
    /// worker 是另一个线程，supervisor 完全可能先跑到读表那一步——于是注入又变成
    /// 「只对下一轮生效」（这正是 2026-09-15 之前的缺陷）。这里的回执把时序钉死：
    /// 同一话题的写入在**本轮** system_prompt 决议之前一定已经落地。
    ///
    /// 返回 `false` = 队列满/已关（事件根本没入队，回执不等待）。
    pub fn dispatch_event_and_flush(
        &self,
        topic: ModEventTopic,
        payload: &str,
        session: Option<&str>,
    ) -> bool {
        let (ack_tx, ack_rx) = std::sync::mpsc::sync_channel(0);
        let queued = self.send_event(topic, payload, session, Some(ack_tx));
        if queued {
            // 有界等待：worker 已退出（关机 / panic）时不把 supervisor 卡死。
            let _ = ack_rx.recv_timeout(EVENT_FLUSH_TIMEOUT);
        }
        queued
    }

    /// 入队（`try_send`，满则丢弃计数、不阻塞）。
    fn send_event(
        &self,
        topic: ModEventTopic,
        payload: &str,
        session: Option<&str>,
        ack: Option<std::sync::mpsc::SyncSender<()>>,
    ) -> bool {
        let queued = self
            .event_tx
            .try_send((topic, payload.to_string(), session.map(str::to_string), ack))
            .is_ok();
        if !queued {
            // S-006（2026-10-16）：从前这里只返回 false，计数**从不自增**——
            // 「这一轮少了注入」在界面与 HTTP 上都看不出来（FINDINGS.md S-006）。
            self.dropped_events.fetch_add(1, Ordering::Relaxed);
        }
        queued
    }

    /// 被丢掉 / 被 worker 跳过的事件条数（S-006：`runtime_state` 把它并进快照）。
    pub fn dropped_events(&self) -> u64 {
        self.dropped_events.load(Ordering::Relaxed)
    }

    #[allow(dead_code)]
    pub fn shutdown(&mut self) {
        for (id, slot) in &self.runtimes {
            if let Some(mut rt) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = rt.shutdown();
            }
            if let Some(e) = self.entries.get_mut(*id) {
                e.status = ModStatus::Disabled;
            }
        }
        // P1.5：registry 级停机后订阅也作废（worker 随 event_tx drop 退出，
        // 路由表不该留下「看起来还在收事件」的残留）。
        self.subscriptions.clear();
        self.subscription_routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        if let Some(j) = self.worker_join.take() {
            let _ = j.join();
        } // drop event_tx → worker 退出。
    }
}

/// 装配用：把 [`ModRegistry`] 包成 supervisor 的 Mod 事件 sink
///（`SupervisorConfig::mod_events`）。
///
/// **`TurnPrompt` 走同步投递**（入队后等 worker 回执），其余话题保持非阻塞
/// `try_send`。理由：`TurnPrompt` 是唯一「Mod 刚写完、supervisor 马上就要读」
/// 的话题（memory 的会话注入槽 / persona 的会话卡），而 `TextDelta` 之类的高频
/// 话题不该被 Mod worker 拖住。
///
/// 启动路径（`cli_entry`）与动态装配路径（`supervisor_slot`）共用这一个函数，
/// 免得两处各写一份「什么时候要 flush」的判断（它们分叉过一次，代价是
/// 注入时序在两条路径上不一致）。
pub fn mod_event_sink(registry: Arc<Mutex<ModRegistry>>) -> crate::supervisor::ModEventSink {
    Arc::new(move |t: ModEventTopic, p: &str, s: Option<&str>| {
        let Ok(reg) = registry.lock() else { return };
        if t == ModEventTopic::TurnPrompt {
            let _ = reg.dispatch_event_and_flush(t, p, s);
            drop(reg);
            crate::mod_external::dispatch_event(t.as_str(), p, s);
        } else {
            let _ = reg.dispatch_event(t, p, s);
        }
    })
}

/// `TurnPrompt` 抢 runtime 槽位锁的短重试次数（rc.3，2026-10-23）。
///
/// 只对这个话题重试：它是 `dispatch_event_and_flush` 的话题，worker 的
/// `try_lock` 失败（host restart 正持锁）在旧实现里是**静默跳过**——宿主已经
/// 回执「这条事件处理完了」，而模型这一轮其实没收到注入（memory / persona 的
/// 会话写入丢了，界面上看不出来）。3 次、每次约 10ms 只覆盖「host 刚要放锁」的
/// 瞬态竞争，不是新的长等待。
const TURN_PROMPT_LOCK_RETRIES: usize = 3;

/// 每次抢锁重试前的等待：约 10ms（3 次 ≈ 30ms 上限，见
/// [`TURN_PROMPT_LOCK_RETRIES`]）。
const TURN_PROMPT_LOCK_RETRY_DELAY: Duration = Duration::from_millis(10);

/// 取 per-Mod runtime 槽位锁：先 `try_lock`，失败时最多再试 `retries` 次、
/// 每次等 [`TURN_PROMPT_LOCK_RETRY_DELAY`]。
///
/// `retries == 0` = 只试一次、不等待（其它话题的既有行为）。只有
/// `TurnPrompt` 传非零值；理由见 [`TURN_PROMPT_LOCK_RETRIES`]。
fn try_lock_with_retries(
    slot: &SharedRuntime,
    retries: usize,
) -> Option<std::sync::MutexGuard<'_, Option<Box<dyn ModRuntime>>>> {
    let mut attempt = 0usize;
    loop {
        if let Ok(guard) = slot.try_lock() {
            return Some(guard);
        }
        if attempt >= retries {
            return None;
        }
        attempt += 1;
        std::thread::sleep(TURN_PROMPT_LOCK_RETRY_DELAY);
    }
}

/// 事件 worker 循环：从有界 channel 收事件，**只对订阅了该 topic 的 Running
/// Mod** 调 `runtime.on_event`（P1.5 订阅路由；独立线程，不阻塞 supervisor；
/// worker 持 per-Mod runtime 的 `Arc<Mutex<...>>` clone，**不持 registry 锁**）。
///
/// - 路由：`HostRegistrar::subscribe` 写的 per-Mod topic 集合（`routes`）。没订阅
///   → 不投递；`unsubscribe` 之后同样不再收到。
/// - `try_lock` 失败（host 正在 restart 持有锁）：`TurnPrompt` 先做 3 次、每次约
///   10ms 的短重试，仍失败 → 计入 `dropped_events` 并跳过该 Mod（不碰槽位、不调
///   `on_event`，继续处理其它 Mod；回执照常发——宿主继续这一轮，这一轮就是没注入）；
///   其它话题维持旧行为：直接跳过、不计数。
/// - 槽位为 `None`（Mod 未启用/已停用）→ 跳过。
/// - `on_event` 返回 `Err` → 清空槽位（失败隔离），host restart 恢复。
#[rustfmt::skip]
pub(super) fn event_worker_loop(
    event_rx: std::sync::mpsc::Receiver<EventMsg>,
    runtimes: BTreeMap<&'static str, SharedRuntime>,
    // P1.5：per-Mod 订阅路由（HostRegistrar 写、worker 只读）。
    routes: SharedSubscriptions,
    // S-006（2026-10-16）：worker 里的两种 skip（host 持锁 / 该 Mod 未启用）是
    // **正常过滤**，不是「事件被丢」——按 per-Mod 累加会让计数随在册 Mod 数膨胀
    //（rc4 起 5 个在册、2 个启用 ⇒ 每条事件 +3），那是个骗人的数。
    // rc.3（2026-10-23）**唯一例外**：`TurnPrompt` 重试后仍抢不到锁 = 这一轮注入
    // 没送达（宿主已经回执说「处理完」），必须计数；其它话题仍不计数。
    dropped: Arc<AtomicU64>,
) {
    while let Ok((topic, payload, session, ack)) = event_rx.recv() {
        // P1.5：按订阅路由。先把「订阅了本 topic 的 Mod id」拷成快照、随即放锁——
        // worker **绝不**持 routes 锁去跑 `on_event`（慢 Mod 会写盘，registry 线程的
        // subscribe / unsubscribe 不该被它堵住）。
        let subscribed: Vec<&'static str> = {
            let guard = routes.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .filter(|(_, topics)| topics.contains(&topic))
                .map(|(id, _)| *id)
                .collect()
        };
        // 只有 `TurnPrompt` 允许抢锁重试（见 TURN_PROMPT_LOCK_RETRIES）。
        // 其它话题传 0 = 只试一次：保持「host 持锁 → 直接跳过、不计数」的旧行为。
        let lock_retries = if topic == ModEventTopic::TurnPrompt { TURN_PROMPT_LOCK_RETRIES } else { 0 };
        for &id in &subscribed {
            let Some(slot) = runtimes.get(id) else { continue };
            let Some(mut guard) = try_lock_with_retries(slot, lock_retries) else {
                // 只有 TurnPrompt 会走到「计丢」分支；其它话题的失败就是既有的静默跳过。
                if lock_retries > 0 {
                    dropped.fetch_add(1, Ordering::Relaxed);
                    tracing::warn!(
                        target: "mod",
                        "Mod {id} 的 runtime 槽位锁被占用：TurnPrompt 重试 {} 次后仍失败，这一轮注入未送达（dropped_events +1）",
                        TURN_PROMPT_LOCK_RETRIES
                    );
                }
                continue // 不碰该 Mod 槽位（也绝不调 on_event）。
            };
            if guard.is_none() { continue } // 未启用 → 跳过。
            // L1：走**带会话**入口；缺省实现原样转发给 on_event，
            // 所以不关心会话的 Mod（如 voice-input）行为一字不变。
            if let Err(err) = guard.as_mut().expect("non-none")
                .on_scoped_event(topic, payload.as_str(), session.as_deref())
            {
                tracing::warn!(target: "mod", "Mod {id} on_event 失败: {err}");
                *guard = None; // 失败 Mod 停止投递（E0 失败隔离）。
            }
        }
        // 回执放在**所有 Mod 都处理完之后**：`dispatch_event_and_flush` 的语义是
        // 「这条事件已经被处理完」，而不是「worker 收到了」。
        if topic != ModEventTopic::TurnPrompt {
            crate::mod_external::dispatch_event(topic.as_str(), payload.as_str(), session.as_deref());
        }
        if let Some(ack) = ack {
            let _ = ack.send(());
        }
    }
}

/// 解析 Mod 配置：`[mods.<id>].enabled` / `.config`（或 `mods/<id>.json`）。
#[rustfmt::skip]
pub(super) fn parse_mod_config(manifest: &serde_json::Value, id: &'static str) -> (bool, serde_json::Value) {
    let Some(obj) = manifest.get("mods").and_then(|m| m.as_object()).and_then(|m| m.get(id)).and_then(|v| v.as_object()) else {
        return (false, serde_json::Value::Object(Default::default()));
    };
    let enabled = obj.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
    let config = obj.get("config").cloned().unwrap_or_else(|| serde_json::Value::Object(Default::default()));
    (enabled, config)
}

/// 一次 Mod 配置提交的**合并**规则（F-0062-01 修复，2026-10-05）。
///
/// # 规则（逐条可测）
///
/// 1. **按键合并**：提交里出现的键覆盖旧值；提交里**没有**的键保留旧值。
///    前端从脱敏配置出发只渲染 spec 字段，spec 之外的既有键同样不该被顺手抹掉。
/// 2. **secret 字段显式空串 = 清除**：`secret_keys`（= 该 Mod
///    `settings_spec` 里 `secret=true` 的字段名）中的键若提交为 `""` / 纯空白，
///    则从配置里**删除该键**（「空 = 没配」，与已移出主仓的 token 类 Mod
///    对空串的判定同口径；2026-10-19 一 Mod 一本地仓库后主仓不再引用它们）。
///    这是**唯一**的删除语法：前端留空 = 不提交 = 保留；要清除就得显式发空串。
/// 3. 非 secret 字段的空串**照存**：它只是这个字段的值，不是删除语法。
///    ——与 `PUT /api/v1/env` 的「空值 = 清除该键」**刻意区分**：那条是密钥文件
///    `.env` 的写入口，这里改的是 Mod 配置；两套语义不通用（把 env 的
///    「空 = 清除」照搬过来，会让「清空一个普通文本框」变成删键）。
pub fn merge_mod_config(
    old: &serde_json::Value,
    submitted: &serde_json::Value,
    secret_keys: &[String],
) -> serde_json::Value {
    let mut merged = old.as_object().cloned().unwrap_or_default();
    if let Some(obj) = submitted.as_object() {
        for (key, value) in obj {
            let blank_secret = secret_keys.iter().any(|k| k == key)
                && value.as_str().is_some_and(|s| s.trim().is_empty());
            if blank_secret {
                merged.remove(key);
            } else {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    serde_json::Value::Object(merged)
}

/// 从 `settings_spec` 取出 `secret=true` 的字段名（供 [`merge_mod_config`]）。
///
/// 用**静态** schema（`ModRegistry::new` 从 factory 预填，未启用也有），
/// 所以停用的 Mod 保存配置时同样受保护。
pub(super) fn secret_keys_of(spec: Option<&ModSettingsSpec>) -> Vec<String> {
    spec.map(|spec| {
        spec.fields
            .iter()
            .filter_map(|field| match field {
                ModSettingField::String {
                    key, secret: true, ..
                } => Some(key.clone()),
                _ => None,
            })
            .collect()
    })
    .unwrap_or_default()
}

/// Host 端的 ModRegistrar 实现（借用到 registry 的共享存储）。
///
/// P1.5：`subscribe` 不再丢弃 `topic`——除了记订阅 id，还写进 worker 读的
/// `routes`（按 Mod 存 topic 集合）；`unsubscribe` 按 id 撤销，最后一个引用该
/// topic 的订阅被撤掉后，路由表里也不再有它（= 不再收到该 topic）。
pub(super) struct HostRegistrar<'a> {
    pub(super) mod_id: &'static str,
    pub(super) settings_specs: &'a mut BTreeMap<&'static str, ModSettingsSpec>,
    pub(super) subscriptions: &'a mut SubscriptionBook,
    pub(super) routes: &'a SharedSubscriptions,
    pub(super) next_id: &'a AtomicU64,
}

impl ModRegistrar for HostRegistrar<'_> {
    fn register_settings(&mut self, spec: ModSettingsSpec) -> Result<(), ModError> {
        spec.validate().map_err(|e| ModError::InvalidSettings {
            mod_id: self.mod_id.to_string(),
            message: e,
        })?;
        self.settings_specs.insert(self.mod_id, spec);
        Ok(())
    }

    #[rustfmt::skip]
    fn subscribe(&mut self, topic: ModEventTopic) -> Result<SubscriptionId, ModError> {
        let id = SubscriptionId(self.next_id.fetch_add(1, Ordering::Relaxed));
        // v1：id 只用于 `unsubscribe`；路由表按 (Mod, topic) 去重（重复订阅同一
        // topic 不会产生重复投递）。
        self.subscriptions.entry(self.mod_id).or_default().push((id, topic));
        self.routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(self.mod_id)
            .or_default()
            .insert(topic);
        Ok(id)
    }

    #[rustfmt::skip]
    fn unsubscribe(&mut self, id: SubscriptionId) -> Result<(), ModError> {
        let Some(subs) = self.subscriptions.get_mut(self.mod_id) else { return Ok(()) };
        subs.retain(|(sid, _)| *sid != id);
        // 同一 topic 可能被订阅多次（不同 id）：只有最后一个引用被撤掉才从路由表
        // 移除，否则「撤掉一个 id」会误伤还在用的订阅。
        let remaining: HashSet<ModEventTopic> = subs.iter().map(|(_, topic)| *topic).collect();
        let mut routes = self.routes.lock().unwrap_or_else(|e| e.into_inner());
        if remaining.is_empty() {
            let _ = routes.remove(self.mod_id);
        } else {
            routes.insert(self.mod_id, remaining);
        }
        Ok(())
    }
}
