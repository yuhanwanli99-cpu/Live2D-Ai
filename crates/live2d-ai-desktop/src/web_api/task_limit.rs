//! 有界后台任务（C1，2026-12-06）。
//!
//! HTTP accept 循环是**单线程**的；任何「读到请求 -> 派生线程 -> 立刻 continue」
//! 的路径都必须有并发上限，否则一个本机进程（或本机浏览器页面）就能把线程数
//! 撑爆、把进程拖进资源耗尽。这里是一个很小的计数信号量：
//!
//! - TaskLimiter::try_acquire **不排队、不阻塞**：拿不到就由调用方立刻回
//!   429/503，并给一句可操作提示；
//! - TaskPermit 在 drop 时自动归还名额（线程 panic 也会 drop）；
//! - 每个受限路径持有自己的 LazyLock<Arc<TaskLimiter>>，互不挤占。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// 有界任务计数器（limit 固定，active 原子增减）。
#[derive(Debug)]
pub struct TaskLimiter {
    limit: usize,
    active: AtomicUsize,
}

impl TaskLimiter {
    /// 新建一个上限为 limit 的限流器；limit = 0 是编程错误。
    pub fn new(limit: usize) -> Arc<Self> {
        assert!(limit > 0, "TaskLimiter limit 必须 > 0");
        Arc::new(Self {
            limit,
            active: AtomicUsize::new(0),
        })
    }

    /// 上限（测试 / 诊断用；生产路径不读）。
    #[cfg(test)]
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// 当前占用数（测试 / 诊断用；生产路径不读）。
    #[cfg(test)]
    pub fn active(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }

    /// 尝试占用一个名额；已满返回 None。
    pub fn try_acquire(self: &Arc<Self>) -> Option<TaskPermit> {
        let mut current = self.active.load(Ordering::Acquire);
        loop {
            if current >= self.limit {
                return None;
            }
            match self.active.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(TaskPermit {
                        limiter: Arc::clone(self),
                    });
                }
                Err(next) => current = next,
            }
        }
    }
}

/// 一张「已占用名额」的凭证；drop 时归还。
#[derive(Debug)]
pub struct TaskPermit {
    limiter: Arc<TaskLimiter>,
}

impl Drop for TaskPermit {
    fn drop(&mut self) {
        self.limiter.active.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquire_up_to_limit_then_reject() {
        let limiter = TaskLimiter::new(2);
        let first = limiter.try_acquire().expect("第 1 个名额");
        let second = limiter.try_acquire().expect("第 2 个名额");
        assert_eq!(limiter.active(), 2);
        assert!(limiter.try_acquire().is_none(), "超过上限必须拒绝");
        drop(first);
        assert_eq!(limiter.active(), 1);
        let again = limiter.try_acquire().expect("归还后应能再拿");
        drop(again);
        drop(second);
        assert_eq!(limiter.active(), 0);
    }

    #[test]
    fn permit_is_returned_on_thread_panic() {
        let limiter = TaskLimiter::new(1);
        let handle = {
            let limiter = Arc::clone(&limiter);
            std::thread::spawn(move || {
                let _permit = limiter.try_acquire().expect("名额");
                panic!("模拟后台任务 panic");
            })
        };
        assert!(handle.join().is_err());
        // 线程 panic 后 permit 已被 drop：额度必须归还，不能永久泄漏。
        assert_eq!(limiter.active(), 0);
        assert!(limiter.try_acquire().is_some());
    }

    #[test]
    fn concurrent_acquire_never_exceeds_limit() {
        use std::sync::atomic::AtomicUsize as Peak;
        let limiter = TaskLimiter::new(4);
        let peak = Arc::new(Peak::new(0));
        let mut handles = Vec::new();
        for _ in 0..16 {
            let limiter = Arc::clone(&limiter);
            let peak = Arc::clone(&peak);
            handles.push(std::thread::spawn(move || {
                for _ in 0..200 {
                    if let Some(permit) = limiter.try_acquire() {
                        let now = limiter.active();
                        peak.fetch_max(now, Ordering::AcqRel);
                        drop(permit);
                    }
                }
            }));
        }
        for handle in handles {
            handle.join().expect("线程不 panic");
        }
        assert!(peak.load(Ordering::Acquire) <= 4);
        assert_eq!(limiter.active(), 0);
    }
}
