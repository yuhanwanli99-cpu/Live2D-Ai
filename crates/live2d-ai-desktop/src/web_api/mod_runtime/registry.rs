//! 协议 2 实例注册表（S6，2026-11-29）。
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

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use live2d_ai_mod_protocol::WindowInfo;
use serde_json::{Value, json};

use super::caps::Capabilities;
use super::events::EventRing;

/// 退休令牌保留数：足够覆盖「停用后旧进程再重试几次」的窗口，又不会无限长。
const RETIRED_TOKEN_KEEP: usize = 64;
/// 停止时等待事件流连接退出的轮询步长（上限 2s 由调用方给）。
const JOIN_POLL: Duration = Duration::from_millis(10);

/// 握手阶段（协议 §3 状态机；对外字符串稳定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Handshake {
    /// 进程已拉起，还没 hello。
    Spawned,
    /// hello 成功（Welcome 已下发）。
    Ready,
    /// 失败（进程退出 / 启动门失败 / 上报错误后需要人工处理）。
    Error,
}

impl Handshake {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Handshake::Spawned => "spawned",
            Handshake::Ready => "ready",
            Handshake::Error => "error",
        }
    }
}

/// 关停信号：宿主停用 / 卸载本实例前置原因，事件流线程发完 shutdown 帧退出。
pub(crate) struct ShutdownLatch {
    reason: Mutex<Option<String>>,
    cond: Condvar,
}

impl ShutdownLatch {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            reason: Mutex::new(None),
            cond: Condvar::new(),
        })
    }

    /// 置关停请求（重复置位以第一次为准：原因不该被后来的覆盖）。
    pub(crate) fn request(&self, reason: &str) {
        let mut guard = self.reason.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(reason.to_string());
        }
        self.cond.notify_all();
    }

    /// 当前关停原因（None = 继续跑）。
    pub(crate) fn reason(&self) -> Option<String> {
        self.reason
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

struct Instance {
    id: String,
    token: String,
    instance: u64,
    pid: u32,
    protocol: String,
    handshake: Handshake,
    function_ready: bool,
    window: Option<WindowInfo>,
    last_error: Option<String>,
    closed: bool,
    /// 子进程 stdout/stderr 行缓冲（与 ExternalProc 共享的 Arc）。
    log_tail: Option<Arc<Mutex<Vec<String>>>>,
    shutdown: Arc<ShutdownLatch>,
    /// 当前事件流连接数（停止要等它归零 ≤2s，确保 shutdown 帧有机会写出）。
    conns: Arc<AtomicUsize>,
}

#[derive(Default)]
struct InnerState {
    /// mod id → 实例（一个 id 同时只该有一个实例）。
    instances: BTreeMap<String, Instance>,
    /// 活跃令牌 → id。
    by_token: HashMap<String, String>,
    /// 退休令牌 → id（停用后仍能回 403 而不是 401）。
    retired: BTreeMap<String, String>,
}

/// 令牌解析结果（HTTP / WS 鉴权复用）。
pub(crate) enum Resolve {
    /// 活跃实例。
    Active { id: String },
    /// 令牌存在但实例已停 / 已换代 → 403。
    Stale,
    /// 缺令牌 / 未知令牌 → 401。
    Unauthorized,
}

/// 一次 spawn 预订：令牌与 instance 号在**进程拉起之前**分配（env 需要它们）。
pub(crate) struct SpawnLease {
    pub(crate) token: String,
    pub(crate) instance: u64,
}

/// WS 事件流线程拿到的最小状态（令牌 + 关停信号 + 连接计数）。
pub(crate) struct StreamAccess {
    pub(crate) shutdown: Arc<ShutdownLatch>,
    conns: Arc<AtomicUsize>,
}

impl StreamAccess {
    /// 一条连接登记；Drop 时自动减计数（停止流程靠它判断 shutdown 帧发完）。
    pub(crate) fn register(self) -> ConnGuard {
        self.conns.fetch_add(1, Ordering::SeqCst);
        ConnGuard {
            conns: Arc::clone(&self.conns),
        }
    }
}

/// 事件流连接计数守卫。
pub(crate) struct ConnGuard {
    conns: Arc<AtomicUsize>,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.conns.fetch_sub(1, Ordering::SeqCst);
    }
}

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
        self.caps
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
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
            if !inner.by_token.contains_key(&candidate) && !inner.retired.contains_key(&candidate)
            {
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
    pub(crate) fn mark_spawned(
        &self,
        token: &str,
        pid: u32,
        log_tail: Arc<Mutex<Vec<String>>>,
    ) {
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
            match inst.handshake {
                Handshake::Ready => return Ok(()),
                Handshake::Error => {
                    return Err(inst
                        .last_error
                        .clone()
                        .unwrap_or_else(|| "握手失败".to_string()));
                }
                Handshake::Spawned => {}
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
        true
    }

    /// 错误上报（不杀进程；只记可见的最后错误）。
    pub(crate) fn record_error(&self, token: &str, code: &str, message: &str) -> bool {
        let mut inner = self.lock();
        let Some(inst) = instance_mut(&mut inner, token) else {
            return false;
        };
        inst.last_error = Some(format!("{code}: {message}"));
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
        true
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
