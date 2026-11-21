//! Host Readiness（通用宿主能力，desk-pet 拆分 M1，2026-11-21）。
//!
//! # 它解决什么
//!
//! 原生前端 Mod 的 UI 线程需要等宿主 **HTTP bind 成功**之后才能开窗——
//! 「bind 失败不留窗口」是启动纪律。此前唯一的信号是宿主日志里那行
//! 「已监听」，Mod 侧根本拿不到。本模块给宿主与 Mod 之间补一条
//! **一次性 readiness 通知**：
//!
//! - 宿主在 `start_server` bind 成功后 [`HostReadinessSignal::publish`] 端口；
//! - Mod 的 UI 线程持 [`HostReadiness`]，用 [`HostReadiness::wait_ready`]
//!   **在 UI 线程**有界等待（绝不在 `ModRuntime::start` 的调用栈里等）；
//! - 未注入（默认 `disabled`）时 `wait_ready` 立刻返回 `None`，Mod 必须把
//!   「拿不到 readiness」如实当能力缺失处理，不得假装已就绪。
//!
//! # 语义红线
//!
//! - 通知**恰好一次**：重复 publish 以第一次为准（bind 重试成功后也不会
//!   撤回或改写端口）；
//! - 等待发生在 Mod 自己的 UI 线程，`start` 快速返回，不阻塞 registry /
//!   supervisor / HTTP；
//! - 这条通道只传「端口已就绪」这一个事实，不承载窗口状态、模型、音频。

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// 宿主就绪事实：HTTP 已绑定在该端口上。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostReady {
    /// 宿主 HTTP 实际绑定的端口（bind 重试后为真实端口）。
    pub port: u16,
}

/// readiness 内部状态（`Waiting` → `Ready(port)`，单向）。
enum ReadinessState {
    Waiting,
    Ready(u16),
}

struct ReadinessShared {
    state: Mutex<ReadinessState>,
    cond: Condvar,
}

/// Mod 侧的等待句柄（等待发生在**调用方线程**，通常是 UI 线程）。
///
/// 默认（未注入）实例 `enabled() == false`：`wait_ready` / `try_ready`
/// 恒 `None`，Mod 必须能察觉并如实报告能力缺失。
#[derive(Clone)]
pub struct HostReadiness {
    shared: Option<Arc<ReadinessShared>>,
}

impl HostReadiness {
    /// 未注入的空实现（`ModServices::new` 的缺省值）。
    pub fn disabled() -> Self {
        Self { shared: None }
    }

    /// 该能力是否可用（Mod 据此在 `state_json` 里如实报告）。
    pub fn enabled(&self) -> bool {
        self.shared.is_some()
    }

    /// 非阻塞读当前就绪事实；未就绪 / 未注入返回 `None`。
    pub fn try_ready(&self) -> Option<HostReady> {
        let shared = self.shared.as_ref()?;
        let guard = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        match &*guard {
            ReadinessState::Ready(port) => Some(HostReady { port: *port }),
            ReadinessState::Waiting => None,
        }
    }

    /// 在**调用方线程**有界等待 readiness（给 UI 线程用；不要在
    /// `ModRuntime::start` 里调用——那会卡住 registry 调用栈）。
    ///
    /// 已就绪（含等待期间就绪）→ `Some(HostReady)`；超时 / 未注入 → `None`。
    pub fn wait_ready(&self, timeout: Duration) -> Option<HostReady> {
        let shared = self.shared.as_ref()?;
        let mut guard = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = std::time::Instant::now() + timeout;
        loop {
            match &*guard {
                ReadinessState::Ready(port) => return Some(HostReady { port: *port }),
                ReadinessState::Waiting => {}
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return None;
            }
            let (next, _) = shared
                .cond
                .wait_timeout(guard, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            guard = next;
        }
    }
}

/// 宿主侧的就绪信号发送端（`start_server` bind 成功后调用一次）。
#[derive(Clone)]
pub struct HostReadinessSignal {
    shared: Option<Arc<ReadinessShared>>,
}

impl HostReadinessSignal {
    /// 未注入的空实现（publish 为 no-op）。
    pub fn disabled() -> Self {
        Self { shared: None }
    }

    /// 发布就绪事实。**幂等**：只有第一次生效；后续调用（含不同端口）被忽略。
    pub fn publish(&self, port: u16) {
        let Some(shared) = &self.shared else { return };
        let mut guard = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(&*guard, ReadinessState::Waiting) {
            *guard = ReadinessState::Ready(port);
            shared.cond.notify_all();
        }
    }
}

/// 创建一对 readiness 通道（宿主持 signal，Mod 持 readiness）。
pub fn readiness_channel() -> (HostReadiness, HostReadinessSignal) {
    let shared = Arc::new(ReadinessShared {
        state: Mutex::new(ReadinessState::Waiting),
        cond: Condvar::new(),
    });
    (
        HostReadiness {
            shared: Some(Arc::clone(&shared)),
        },
        HostReadinessSignal {
            shared: Some(shared),
        },
    )
}

#[cfg(test)]
#[path = "readiness_tests.rs"]
mod tests;
