//! 协议 2 实例的状态类型（自 registry.rs 拆出，2026-11-29）。
//!
//! 拆分原因：registry.rs 里的类型 + 方法合起来超过 500 行（仓库硬门禁）。
//! 这里只放**数据形状**（实例 / 令牌解析结果 / 关停信号 / 连接计数），
//! 锁内不变量与状态迁移仍集中在 registry.rs 的 impl——同一把锁管哪些字段
//! 仍在一处可见。

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use live2d_ai_mod_protocol::WindowInfo;

/// 握手阶段（协议 §3 状态机；对外字符串稳定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Handshake {
    /// 进程已拉起，还没 hello。
    Spawned,
    /// hello 成功（Welcome 已下发）。
    Ready,
    /// 失败（启动门失败 / 上报错误后需要人工处理）。
    Error,
    /// 进程已退出但没上报 close（崩溃 / 被外部杀）：状态端点据此如实报，不装 ready。
    Exited,
}

impl Handshake {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Handshake::Spawned => "spawned",
            Handshake::Ready => "ready",
            Handshake::Error => "error",
            Handshake::Exited => "exited",
        }
    }
}

/// 关停信号：宿主停用 / 卸载本实例前置原因，事件流线程发完 shutdown 帧退出。
pub(crate) struct ShutdownLatch {
    reason: Mutex<Option<String>>,
    cond: Condvar,
}

impl ShutdownLatch {
    pub(crate) fn new() -> Arc<Self> {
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

pub(crate) struct Instance {
    pub(crate) id: String,
    pub(crate) token: String,
    pub(crate) instance: u64,
    pub(crate) pid: u32,
    pub(crate) protocol: String,
    pub(crate) handshake: Handshake,
    pub(crate) function_ready: bool,
    pub(crate) window: Option<WindowInfo>,
    pub(crate) last_error: Option<String>,
    pub(crate) retryable: bool,
    pub(crate) model_preflight_failed: bool,
    pub(crate) closed: bool,
    /// 子进程 stdout/stderr 行缓冲（与 ExternalProc 共享的 Arc）。
    pub(crate) log_tail: Option<Arc<Mutex<Vec<String>>>>,
    pub(crate) shutdown: Arc<ShutdownLatch>,
    /// 当前事件流连接数（停止要等它归零 ≤2s，确保 shutdown 帧有机会写出）。
    pub(crate) conns: Arc<AtomicUsize>,
}

#[derive(Default)]
pub(crate) struct InnerState {
    /// mod id → 实例（一个 id 同时只该有一个实例）。
    pub(crate) instances: BTreeMap<String, Instance>,
    /// 活跃令牌 → id。
    pub(crate) by_token: HashMap<String, String>,
    /// 退休令牌 → id（停用后仍能回 403 而不是 401）。
    pub(crate) retired: BTreeMap<String, String>,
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
    pub(crate) conns: Arc<AtomicUsize>,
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
