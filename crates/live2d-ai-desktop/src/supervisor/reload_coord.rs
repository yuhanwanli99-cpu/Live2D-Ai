//! 热重载请求 / 回话协调器（M1R4R，从 `supervisor.rs` 拆出以守住 ≤500 行）。
//!
//! # 为什么需要代次
//!
//! 旧实现是一个 `Mutex<Option<SyncSender>>` 单槽：`reload_reported` 先写槽
//! 再发信号。watcher 与 PATCH 并发时，后写者覆盖前者 → 先来者超时、且
//! supervisor 只回一次，结果**错配**。
//!
//! # 为什么结果要按代保存（M1R4R 返修）
//!
//! 只存 `completed_gen + 单一 last_outcome` 仍会错代：watcher 看到 gen1 完成
//! 但还没来得及取结果时 gen2 已完成并覆盖 → 把 gen2 的 Err 当 gen1，漏刷
//! 上一代。现在每代结果进 `outcomes`（保留最近 32 代），观察者必须用
//! [`ReloadCoordinator::outcome_for`] 取**本代**结果。
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};

/// 保留最近多少代的完成结果；超窗的旧代只能报「不可追溯」（`None`）。
const OUTCOME_RETENTION: usize = 32;
/// 等待者上限：超时未离开的接收端可能短暂累积；超过上限丢最旧（其结果本来
/// 也无人接收，活着的按 timeout 语义返回）。
const WAITER_CAP: usize = 64;

pub(crate) struct ReloadCoordinator {
    inner: Mutex<ReloadInner>,
}

struct ReloadInner {
    /// 已分配的最高代次。
    next_gen: u64,
    /// 已请求、尚未被 supervisor 消费的代次（`None` = 当前没有待处理请求）。
    pending_gen: Option<u64>,
    /// 已完成（成功或失败）的最高代次。
    completed_gen: u64,
    /// 最近 `OUTCOME_RETENTION` 代的完成结果（按代保存）。
    outcomes: VecDeque<(u64, Result<(), String>)>,
    /// 最近 `OUTCOME_RETENTION` 代**成功时**的解析结果（按代保存；follow-up
    /// 必须用本代的 settings，不得用「最新一代」冒充历史代）。
    settings: VecDeque<(u64, live2d_ai_runtime::AppSettings)>,
    /// 已在等待收口的代（queued follow-up 去重：同一代只允许一个）。
    followups: HashSet<u64>,
    /// 等待者：`(代次, 回话端)`。容量 1 的同步通道——绝不阻塞 supervisor。
    waiters: Vec<(u64, std::sync::mpsc::SyncSender<Result<(), String>>)>,
}

impl ReloadCoordinator {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(ReloadInner {
                next_gen: 0,
                pending_gen: None,
                completed_gen: 0,
                outcomes: VecDeque::new(),
                settings: VecDeque::new(),
                followups: HashSet::new(),
                waiters: Vec::new(),
            }),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ReloadInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 登记一次请求：返回 `(代次, 回话端)`；已有未消费请求时合流到同一代次。
    pub(crate) fn request(&self) -> (u64, std::sync::mpsc::Receiver<Result<(), String>>) {
        let mut g = self.lock();
        if g.pending_gen.is_none() {
            g.next_gen += 1;
            g.pending_gen = Some(g.next_gen);
        }
        let gen_id = g.pending_gen.expect("pending_gen 刚被置位");
        if g.waiters.len() >= WAITER_CAP {
            g.waiters.remove(0);
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        g.waiters.push((gen_id, tx));
        (gen_id, rx)
    }

    /// supervisor 侧：消费待处理请求（与 `reload_pending.swap(false)` 同期）。
    pub(crate) fn claim(&self) -> Option<u64> {
        self.lock().pending_gen.take()
    }

    /// supervisor 侧：把结果发给 `gen_id` 及更早的等待者，并**按代**记录。
    pub(crate) fn complete(
        &self,
        gen_id: u64,
        outcome: &Result<(), String>,
        settings: Option<live2d_ai_runtime::AppSettings>,
    ) {
        let mut g = self.lock();
        if gen_id > g.completed_gen {
            g.completed_gen = gen_id;
        }
        g.outcomes.push_back((gen_id, outcome.clone()));
        while g.outcomes.len() > OUTCOME_RETENTION {
            g.outcomes.pop_front();
        }
        if let Some(s) = settings {
            g.settings.push_back((gen_id, s));
            while g.settings.len() > OUTCOME_RETENTION {
                g.settings.pop_front();
            }
        }
        let mut keep = Vec::new();
        for (wg, tx) in g.waiters.drain(..) {
            if wg <= gen_id {
                // 等待者超时走了 → try_send 失败，丢弃即可。
                let _ = tx.try_send(outcome.clone());
            } else {
                keep.push((wg, tx));
            }
        }
        g.waiters = keep;
    }

    pub(crate) fn completed_gen(&self) -> u64 {
        self.lock().completed_gen
    }

    /// 最近一次完成的结果（诊断/测试用；收口必须用 [`Self::outcome_for`]）。
    #[allow(dead_code)]
    pub(crate) fn last_outcome(&self) -> Option<Result<(), String>> {
        self.lock().outcomes.back().map(|(_, o)| o.clone())
    }

    /// **按代**取完成结果；`None` = 该代尚未完成或已出保留窗。
    pub(crate) fn outcome_for(&self, gen_id: u64) -> Option<Result<(), String>> {
        self.lock()
            .outcomes
            .iter()
            .find(|(g, _)| *g == gen_id)
            .map(|(_, o)| o.clone())
    }

    /// **按代**取成功时的解析结果；`None` = 该代失败 / 未完成 / 已出窗。
    pub(crate) fn settings_for(&self, gen_id: u64) -> Option<live2d_ai_runtime::AppSettings> {
        self.lock()
            .settings
            .iter()
            .find(|(g, _)| *g == gen_id)
            .map(|(_, s)| s.clone())
    }

    /// 登记一个 follow-up；返回 `false` = 该代已有等待者（幂等去重）。
    pub(crate) fn begin_followup(&self, gen_id: u64) -> bool {
        self.lock().followups.insert(gen_id)
    }

    /// follow-up 结束（成功/失败/放弃都调用）。
    pub(crate) fn end_followup(&self, gen_id: u64) {
        self.lock().followups.remove(&gen_id);
    }
}
