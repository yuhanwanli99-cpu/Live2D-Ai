//! 协议 2 实例注册表（S6，2026-11-29）。
//!
//! # 行数豁免（AGENTS.md「源码 ≤500 行，豁免 ≤1000 需头注理由」）
//!
//! 本文件约 530 行（>500、<1000）。理由：实例状态机的**锁内不变量**（令牌 ↔
//! 实例双向映射、退休表决定 401 还是 403、Condvar 的唤醒时机、连接计数与
//! shutdown latch 的生命周期）必须放在同一处才看得见「同一把锁管哪些字段」；
//! 拆成 registry/state/lease 三个文件反而让这些不变量跨越模块边界。测试在
//! 兄弟文件 `registry_tests.rs`（不计入本文件口径）。
//!
//! # 一张表管什么
//!
//! 每个协议 2 进程 = **一个实例**：一次性令牌（32 hex）、进程内单调 instance 号、
//! pid、握手阶段（spawned → ready → function_ready）、窗口 / 错误 / 关窗、事件流
//! 连接计数。HTTP 端点与 WS 事件流都先按 Bearer 令牌查这张表——**令牌只对本次
//! 实例有效**，停用 / 卸载 / 进程退出即作废。
//!
//! # 401 与 403 的分界（协议 §2）
//!
//! - 令牌**没见过**（缺头 / 乱写）：401 unauthorized；
//! - 令牌**见过但实例已停 / 已换代**：403 host_context_missing——旧进程可能还在
//!   重试，必须告诉它「不是你写错了，是这个实例没了」，而不是让它一直 401。
//!
//! 为此作废令牌进一张有界「退休表」（保留最近 64 个），仍能分辨两种失败。
//!
//! # 为什么等待握手不持锁
//!
//! 启动门在请求线程里等 hello；hello 由同一进程的 HTTP 处理线程写入。若
//! wait 持着注册表锁，hello 永远进不来 → 必然超时。因此所有等待都走条件变量
//! Condvar：写状态的一方 notify，等待方 wait_timeout 后重新读。
//!
//! # 令牌从哪来（无新依赖）
//!
//! 不引入 rand / getrandom：用 std 的 RandomState（其密钥来自操作系统随机源）
//! 对「时间 + 进程 id + 进程内计数器」做 SipHash，拼出 128 bit / 32 hex。它只保护
//! 回环端口上的一次性会话令牌，强度足够；**不是**长期凭据。

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use live2d_ai_mod_protocol::WindowInfo;
use serde_json::{Value, json};

use super::caps::Capabilities;
use super::events::EventRing;
pub(crate) use super::state::Resolve;
use super::state::{Handshake, InnerState, Instance, SpawnLease, StreamAccess};
// ws.rs / http.rs / 测试仍从 registry 路径取这些类型（拆分前的 import 路径不变）。
pub(crate) use super::state::{ConnGuard, ShutdownLatch};

/// 退休令牌保留数：足够覆盖「停用后旧进程再重试几次」的窗口，又不会无限长。
const RETIRED_TOKEN_KEEP: usize = 64;
/// 停止时等待事件流连接退出的轮询步长（上限 2s 由调用方给）。
const JOIN_POLL: Duration = Duration::from_millis(10);

/// 协议 2 运行时注册表（ServerContext 上一个 Arc；全进程共享）。
pub(crate) struct RuntimeRegistry {
    inner: Mutex<InnerState>,
    changed: Condvar,
    ring: Arc<EventRing>,
    caps: RwLock<Capabilities>,
    next_instance: AtomicU64,
}

impl RuntimeRegistry {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(InnerState::default()),
            changed: Condvar::new(),
            ring: EventRing::new(),
            caps: RwLock::new(Capabilities::default()),
            next_instance: AtomicU64::new(0),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, InnerState> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 订阅前端事件 hub（幂等；同 hub 不重复起线程）。
    pub(crate) fn attach_hub(&self, hub: Arc<live2d_ai_mod_system::FrontendEventHub>) {
        self.ring.attach(hub);
    }

    /// 事件环句柄（WS 首帧 / 续接用）。
    pub(crate) fn event_ring(&self) -> Arc<EventRing> {
        Arc::clone(&self.ring)
    }

    /// 注入宿主能力（cli_entry 装配一次；缺省 = 全不可用）。
    pub(crate) fn set_capabilities(&self, caps: Capabilities) {
        *self.caps.write().unwrap_or_else(|e| e.into_inner()) = caps;
    }

    /// 当前能力快照（每次请求 clone 一份，调用期间不持锁）。
    pub(crate) fn capabilities(&self) -> Capabilities {
        self.caps.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// 预订一次 spawn：分配令牌与 instance 号（同 id 旧实例立即作废）。
    pub(crate) fn begin_spawn(&self, id: &str, protocol: &str) -> SpawnLease {
        let mut inner = self.lock();
        if let Some(old) = inner.instances.remove(id) {
            inner.by_token.remove(&old.token);
            inner.retired.insert(old.token, id.to_string());
        }
        let token = loop {
            let candidate = generate_token();
            if !inner.by_token.contains_key(&candidate) && !inner.retired.contains_key(&candidate) {
                break candidate;
            }
        };
        let instance_no = self.next_instance.fetch_add(1, Ordering::Relaxed) + 1;
        let instance = Instance {
            id: id.to_string(),
            token: token.clone(),
            instance: instance_no,
            pid: 0,
            protocol: protocol.to_string(),
            handshake: Handshake::Spawned,
            function_ready: false,
            window: None,
            last_error: None,
            retryable: true,
            model_preflight_failed: false,
            closed: false,
            log_tail: None,
            shutdown: ShutdownLatch::new(),
            conns: Arc::new(AtomicUsize::new(0)),
        };
        inner.by_token.insert(token.clone(), id.to_string());
        inner.instances.insert(id.to_string(), instance);
        trim_retired(&mut inner);
        drop(inner);
        self.changed.notify_all();
        SpawnLease {
            token,
            instance: instance_no,
        }
    }

    /// spawn 成功后补 pid 与日志缓冲（status 的 log_tail 来源）。
    pub(crate) fn mark_spawned(&self, token: &str, pid: u32, log_tail: Arc<Mutex<Vec<String>>>) {
        let mut inner = self.lock();
        if let Some(inst) = instance_mut(&mut inner, token) {
            inst.pid = pid;
            inst.log_tail = Some(log_tail);
        }
    }

    /// hello 成功（幂等：重复 hello 保持 ready，不清 function_ready）。
    pub(crate) fn mark_ready(&self, token: &str, window: Option<WindowInfo>) {
        let mut inner = self.lock();
        if let Some(inst) = instance_mut(&mut inner, token)
            && inst.handshake == Handshake::Spawned
        {
            inst.handshake = Handshake::Ready;
            if window.is_some() {
                inst.window = window;
            }
        }
        drop(inner);
        self.changed.notify_all();
    }

    /// 等 hello 到达（启动门用；不持锁等待）。
    pub(crate) fn wait_hello(&self, token: &str, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        let mut inner = self.lock();
        loop {
            let Some(id) = inner.by_token.get(token).cloned() else {
                return Err("实例已回收".to_string());
            };
            let Some(inst) = inner.instances.get(&id) else {
                return Err("实例已回收".to_string());
            };
            if !inst.retryable
                && let Some(reason) = &inst.last_error
            {
                return Err(reason.clone());
            }
            match inst.handshake {
                Handshake::Ready => return Ok(()),
                Handshake::Error => {
                    return Err(inst
                        .last_error
                        .clone()
                        .unwrap_or_else(|| "握手失败".to_string()));
                }
                Handshake::Spawned => {}
                Handshake::Exited => {
                    return Err(inst
                        .last_error
                        .clone()
                        .unwrap_or_else(|| "进程已退出".to_string()));
                }
            }
            let now = Instant::now();
            if now >= deadline {
                return Err("hello 超时（5s）".to_string());
            }
            let (guard, _) = self
                .changed
                .wait_timeout(inner, deadline.saturating_duration_since(now))
                .unwrap_or_else(|e| e.into_inner());
            inner = guard;
        }
    }

    /// 功能就绪上报（窗口可见）；hello 之前调用返回 false（409 bad_request）。
    pub(crate) fn mark_function_ready(&self, token: &str, window: WindowInfo) -> bool {
        let mut inner = self.lock();
        let Some(inst) = instance_mut(&mut inner, token) else {
            return false;
        };
        if inst.handshake != Handshake::Ready {
            return false;
        }
        inst.function_ready = true;
        inst.window = Some(window);
        drop(inner);
        self.changed.notify_all();
        true
    }

    /// 握手成功后还要等 Mod 确认功能可用。
    pub(crate) fn wait_function_ready(
        &self,
        token: &str,
        timeout: Duration,
        mut is_alive: impl FnMut() -> bool,
    ) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        let mut inner = self.lock();
        loop {
            let instance = inner
                .by_token
                .get(token)
                .and_then(|id| inner.instances.get(id));
            let Some(inst) = instance else {
                return Err("实例已回收".to_string());
            };
            if !inst.retryable
                && let Some(reason) = inst.last_error.as_ref()
            {
                return Err(reason.clone());
            }
            if inst.closed || !is_alive() {
                return Err(inst
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "功能就绪前进程已退出".to_string()));
            }
            if inst.function_ready {
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("等待功能就绪超时".to_string());
            }
            let (guard, _) = self
                .changed
                .wait_timeout(inner, remaining.min(Duration::from_millis(100)))
                .unwrap_or_else(|e| e.into_inner());
            inner = guard;
        }
    }

    /// 错误上报（不杀进程；只记可见的最后错误）。
    pub(crate) fn record_error(
        &self,
        token: &str,
        code: &str,
        message: &str,
        retryable: bool,
    ) -> bool {
        let mut inner = self.lock();
        let Some(inst) = instance_mut(&mut inner, token) else {
            return false;
        };
        inst.last_error = Some(format!("{code}: {message}"));
        inst.retryable = retryable;
        drop(inner);
        self.changed.notify_all();
        true
    }

    /// 正常关窗上报。
    pub(crate) fn mark_closed(&self, token: &str, reason: &str) -> bool {
        let mut inner = self.lock();
        let Some(inst) = instance_mut(&mut inner, token) else {
            return false;
        };
        inst.closed = true;
        tracing::info!(target: "mod", mod_id = %inst.id, reason, "协议 2 Mod 正常关窗");
        drop(inner);
        self.changed.notify_all();
        true
    }

    /// 进程存活探测（GET /api/v1/mods/runtime 前调用）：
    /// 「进程已死但没上报 close」（崩溃 / 被外部杀）的实例如实标成 `exited` 并补一条原因，
    /// 不让状态端点把死进程继续报成 ready。已关窗 / 已标过的不动。
    pub(crate) fn mark_exited_if_dead(&self, alive: impl Fn(&str) -> Option<bool>) {
        let candidates: Vec<_> = self
            .lock()
            .instances
            .values()
            .filter(|inst| !inst.closed && inst.handshake == Handshake::Ready)
            .map(|inst| (inst.id.clone(), inst.instance))
            .collect();
        let exited: Vec<_> = candidates
            .into_iter()
            .filter(|(id, _)| alive(id) == Some(false))
            .collect();
        let mut inner = self.lock();
        for (id, instance) in exited {
            if let Some(inst) = inner.instances.get_mut(&id)
                && inst.instance == instance
                && !inst.closed
                && inst.handshake == Handshake::Ready
            {
                inst.handshake = Handshake::Exited;
                if inst.last_error.is_none() {
                    inst.last_error = Some("进程已退出（未上报 close）".to_string());
                }
                tracing::info!(
                    target: "mod",
                    mod_id = %inst.id,
                    pid = inst.pid,
                    "协议 2 Mod 进程已退出（状态置 exited）"
                );
            }
        }
    }

    /// 启动门失败 / 主动清理：移除实例、令牌退休。
    pub(crate) fn abort(&self, token: &str) {
        let mut inner = self.lock();
        if let Some(id) = inner.by_token.remove(token) {
            inner.instances.remove(&id);
            inner.retired.insert(token.to_string(), id);
        }
        trim_retired(&mut inner);
        drop(inner);
        self.changed.notify_all();
    }

    /// 退休失败的启动令牌，保留不可重试的原因及该次进程的日志。
    pub(crate) fn abort_start(&self, token: &str) {
        let mut inner = self.lock();
        if let Some(id) = inner.by_token.remove(token) {
            if let Some(inst) = inner.instances.get_mut(&id) {
                if inst.retryable {
                    inner.instances.remove(&id);
                } else {
                    inst.handshake = Handshake::Error;
                    inst.function_ready = false;
                }
            }
            inner.retired.insert(token.to_string(), id);
        }
        trim_retired(&mut inner);
        drop(inner);
        self.changed.notify_all();
    }

    pub(crate) fn blocked_start(&self, id: &str) -> Option<(String, bool)> {
        let inner = self.lock();
        let inst = inner.instances.get(id)?;
        if inst.handshake != Handshake::Error || inst.retryable {
            return None;
        }
        Some((inst.last_error.clone()?, inst.model_preflight_failed))
    }

    pub(crate) fn allow_start_retry(&self, id: &str) {
        let mut inner = self.lock();
        if inner.instances.get(id).is_some_and(|inst| {
            inst.handshake == Handshake::Error
                && !inst.retryable
                && !inner.by_token.contains_key(&inst.token)
        }) {
            inner.instances.remove(id);
        }
    }

    pub(crate) fn record_model_preflight_failure(&self, id: &str, message: &str) {
        let error = format!("model_unavailable: {message}");
        if self
            .blocked_start(id)
            .is_some_and(|(previous, _)| previous == error)
        {
            return;
        }
        let lease = self.begin_spawn(id, live2d_ai_mod_protocol::PROTOCOL_V2);
        self.record_error(&lease.token, "model_unavailable", message, false);
        {
            let mut inner = self.lock();
            if let Some(inst) = instance_mut(&mut inner, &lease.token) {
                inst.model_preflight_failed = true;
            }
        }
        self.abort_start(&lease.token);
        tracing::warn!(target: "mod", mod_id = id, instance = lease.instance, reason = %error, "模型预检失败");
    }

    /// 进程自己退出了（启动门之后 / 运行期）：标 error，last_error 说明原因。
    pub(crate) fn process_exited(&self, token: &str) {
        let mut inner = self.lock();
        if let Some(inst) = instance_mut(&mut inner, token) {
            inst.handshake = Handshake::Error;
            if !inst.closed {
                inst.last_error =
                    Some("process_exited：进程已退出（没有正常 close 上报）".to_string());
            }
            let id = inst.id.clone();
            drop(inner);
            tracing::warn!(target: "mod", mod_id = %id, "协议 2 Mod 进程已退出");
            self.changed.notify_all();
        }
    }

    /// 停用 / 卸载：先请事件流发 shutdown 帧（不等，调用方随后等连接归零）。
    pub(crate) fn request_shutdown(&self, token: &str, reason: &str) -> bool {
        let inner = self.lock();
        let Some(id) = inner.by_token.get(token) else {
            return false;
        };
        let Some(inst) = inner.instances.get(id) else {
            return false;
        };
        inst.shutdown.request(reason);
        true
    }

    /// 等事件流连接全部退出（shutdown 帧已写出）；超时返回 false（调用方仍 kill）。
    pub(crate) fn wait_streams_closed(&self, token: &str, timeout: Duration) -> bool {
        let conns = {
            let inner = self.lock();
            let Some(id) = inner.by_token.get(token) else {
                return true;
            };
            inner.instances.get(id).map(|i| Arc::clone(&i.conns))
        };
        let Some(conns) = conns else {
            return true;
        };
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if conns.load(Ordering::SeqCst) == 0 {
                return true;
            }
            std::thread::sleep(JOIN_POLL);
        }
        conns.load(Ordering::SeqCst) == 0
    }

    /// 停用 / 卸载收尾：移除实例、令牌退休。
    pub(crate) fn finish_shutdown(&self, token: &str) {
        self.abort(token);
    }

    /// 令牌解析（401 / 403 分界见模块头注）。
    pub(crate) fn resolve(&self, token: Option<&str>) -> Resolve {
        let Some(token) = token else {
            return Resolve::Unauthorized;
        };
        let inner = self.lock();
        match inner.by_token.get(token) {
            Some(id) => Resolve::Active { id: id.clone() },
            None if inner.retired.contains_key(token) => Resolve::Stale,
            None => Resolve::Unauthorized,
        }
    }

    /// 事件流线程需要的最小状态。
    pub(crate) fn stream_access(&self, token: &str) -> Option<StreamAccess> {
        let inner = self.lock();
        let id = inner.by_token.get(token)?;
        let inst = inner.instances.get(id)?;
        Some(StreamAccess {
            shutdown: Arc::clone(&inst.shutdown),
            conns: Arc::clone(&inst.conns),
        })
    }

    /// 只读状态端点（GET /api/v1/mods/runtime）。
    ///
    /// 行字段 = 设计 §3 的九个 + M4 复验要的 log_tail（该子进程最近 20 行
    /// stdout/stderr，用于判定桌宠真实状态与原因）。
    pub(crate) fn status_json(&self) -> Value {
        let inner = self.lock();
        let mods: Vec<Value> = inner
            .instances
            .values()
            .map(|inst| {
                json!({
                    "id": inst.id,
                    "pid": inst.pid,
                    "protocol": inst.protocol,
                    "instance": inst.instance,
                    "handshake": inst.handshake.as_str(),
                    "function_ready": inst.function_ready,
                    "window": inst.window,
                    "last_error": inst.last_error,
                    "closed": inst.closed,
                    "log_tail": log_tail_of(inst),
                })
            })
            .collect();
        json!({ "mods": mods })
    }
}

/// 取子进程日志最近 20 行（status 专用；锁只做一次拷贝）。
fn log_tail_of(inst: &Instance) -> Vec<String> {
    let Some(lines) = inst.log_tail.as_ref() else {
        return Vec::new();
    };
    let lines = lines.lock().unwrap_or_else(|e| e.into_inner());
    lines.iter().rev().take(20).rev().cloned().collect()
}

fn instance_mut<'a>(inner: &'a mut InnerState, token: &str) -> Option<&'a mut Instance> {
    let id = inner.by_token.get(token)?.clone();
    inner.instances.get_mut(&id)
}

fn trim_retired(inner: &mut InnerState) {
    while inner.retired.len() > RETIRED_TOKEN_KEEP {
        inner.retired.pop_first();
    }
}

/// 生成 32 hex 一次性令牌（无新依赖；强度说明见模块头注）。
fn generate_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = u64::from(std::process::id());
    let state = RandomState::new();
    let mut hi = state.build_hasher();
    hi.write_u64(nanos as u64);
    hi.write_u64(counter);
    hi.write_u64(pid);
    let hi = hi.finish();
    let mut lo = state.build_hasher();
    lo.write_u64((nanos >> 64) as u64);
    lo.write_u64(hi);
    lo.write_u64(pid);
    let lo = lo.finish();
    format!("{hi:016x}{lo:016x}")
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
