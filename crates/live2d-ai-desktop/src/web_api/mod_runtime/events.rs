//! 协议 2 事件环与投影（S6，2026-11-29）。
//!
//! # 为什么需要**宿主侧**环
//!
//! 宿主已有的 `FrontendEventHub` 只提供「快照 + 有界订阅通道」，没有历史回放：
//! 新连接（或桌宠断线重连）要按 `after=N` 补发 `seq>N` 的增量，就必须有一份
//! **跨连接存活**的最近事件缓存。本模块订阅 hub，把事件原样（**不重编号**，
//! seq 仍是 hub 全局序号）抄进容量 256 的环；WS 连接从环里做首帧快照与续接。
//!
//! # 缺口语义（协议 §2.6）
//!
//! - hub 订阅通道容量 1024，抄写线程每 5ms 排空一次；正常不会溢出。
//! - 真溢出时（抄写线程被系统调度饿死等），记下 `dropped_below = 当时快照
//!   last_seq`：此后 `after < dropped_below` 的续接一律不覆盖，改发 resync。
//! - 环只淘汰最旧（容量 256）；`after+1 < 最旧 seq` 同样判缺口。
//!
//! 消费方（桌宠）无条件采纳 resync 快照、丢弃 `seq<=last_seq`，因此缺口不会
//! 造成旧事件重复执行——这正是协议要求宿主如实报缺口、而不是假装连续的缘由。

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::Duration;

use live2d_ai_mod_protocol::{FrontendEventInfo, FrontendSnapshotInfo, ReplyProgressInfo};
use live2d_ai_mod_system::{
    FrontendEvent, FrontendEventHub, FrontendEventItem, FrontendEventKind, FrontendSnapshot,
};

/// 事件环容量（协议 §2.6 规定 256）。
pub(crate) const RING_CAPACITY: usize = 256;
/// hub 订阅通道容量：比环大一个量级，抄写线程短暂停顿时不丢事件。
const SUBSCRIBER_CAPACITY: usize = 1024;
/// 抄写线程轮询间隔（无事件时的睡眠；有事件时连续排空）。
const COLLECT_INTERVAL: Duration = Duration::from_millis(5);

/// 宿主前端快照 → 协议快照（字段一一对应，无推断）。
pub(crate) fn snapshot_info(snapshot: &FrontendSnapshot) -> FrontendSnapshotInfo {
    FrontendSnapshotInfo {
        last_seq: snapshot.last_seq,
        epoch: snapshot.epoch,
        session: snapshot.session.clone(),
        turn: snapshot.turn,
        voice_active: snapshot.voice_active,
    }
}

/// 宿主前端事件 → 协议事件（kind 字符串与 hub 的 as_str 同源）。
pub(crate) fn event_info(event: &FrontendEvent) -> FrontendEventInfo {
    let text = match &event.kind {
        FrontendEventKind::UserLine { text } | FrontendEventKind::Sentence { text } => {
            Some(text.clone())
        }
        FrontendEventKind::ReplyProgress { text, .. } => Some(text.clone()),
        FrontendEventKind::VoiceStarted
        | FrontendEventKind::VoiceEnded
        | FrontendEventKind::NewEpoch => None,
    };
    FrontendEventInfo {
        seq: event.seq,
        epoch: event.epoch,
        session: event.session.clone(),
        turn: event.turn,
        kind: event.kind.as_str().to_string(),
        text,
        reply: match &event.kind {
            FrontendEventKind::ReplyProgress {
                revision, ended, ..
            } => Some(ReplyProgressInfo {
                message_id: event.turn.unwrap_or_default(),
                revision: *revision,
                ended: *ended,
            }),
            _ => None,
        },
    }
}

struct RingInner {
    events: VecDeque<FrontendEventInfo>,
    /// `after < dropped_below` 表示中间有缺口（hub 通道溢出丢过事件）。
    dropped_below: u64,
    /// 当前订阅的 hub（同 ARC 指针即「已订阅」，避免重复起抄写线程）。
    hub: Option<Arc<FrontendEventHub>>,
    /// 订阅代次：换 hub 时 +1，旧抄写线程看到代次不符自行退出。
    generation: u64,
}

/// 容量 256 的事件环（宿主侧跨连接存活）。
pub(crate) struct EventRing {
    inner: Mutex<RingInner>,
}

impl EventRing {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(RingInner {
                events: VecDeque::new(),
                dropped_below: 0,
                hub: None,
                generation: 0,
            }),
        })
    }

    /// 订阅 hub 并启动抄写线程（幂等：同一个 hub 重复调用是 no-op）。
    ///
    /// 换 hub（测试 / with_frontend_events_hub 替换）时递增代次，旧线程在
    /// 下一次轮询发现代次不符即退出——不会留下两条线程往同一个环里写。
    pub(crate) fn attach(self: &Arc<Self>, hub: Arc<FrontendEventHub>) {
        let (receiver, generation) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner
                .hub
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &hub))
            {
                return;
            }
            inner.hub = Some(Arc::clone(&hub));
            inner.generation += 1;
            (hub.subscribe(SUBSCRIBER_CAPACITY), inner.generation)
        };
        let weak = Arc::downgrade(self);
        let spawned = thread::Builder::new()
            .name("mod-runtime-events".to_string())
            .spawn(move || collect_loop(weak, receiver, generation));
        if let Err(err) = spawned {
            tracing::error!(target: "mod", "事件环抄写线程启动失败：{err}");
        }
    }

    /// 当前环内最新 seq（0 = 尚无事件）。测试与排障用；生产路径按 cursor
    /// 增量推进，不依赖它。
    #[cfg(test)]
    pub(crate) fn latest_seq(&self) -> u64 {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.events.back().map(|event| event.seq).unwrap_or(0)
    }

    /// `after` 之后的增量是否被环**完整**覆盖。
    ///
    /// - `after > latest`：客户端声称的事件宿主没发过（或宿主换代）→ 不覆盖；
    /// - 有溢出缺口且 `after < dropped_below` → 不覆盖；
    /// - 环空：只有 after == 0（无历史）才算覆盖；
    /// - 其余：after+1 >= 最旧 seq 即从 after+1 起连续。
    pub(crate) fn covers(&self, after: u64) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(front) = inner.events.front() else {
            return after == 0;
        };
        if after > inner.events.back().map(|e| e.seq).unwrap_or(0) {
            return false;
        }
        if after < inner.dropped_below {
            return false;
        }
        after + 1 >= front.seq
    }

    /// 环内 `seq > after` 的事件（按序，克隆；调用方按 seq 去重）。
    pub(crate) fn replay_after(&self, after: u64) -> Vec<FrontendEventInfo> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .events
            .iter()
            .filter(|event| event.seq > after)
            .cloned()
            .collect()
    }

    /// 写一条事件（抄写线程生产；测试直接注入已验证的序号序列）。
    pub(crate) fn push(&self, event: &FrontendEvent) {
        let info = event_info(event);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.events.back().is_some_and(|last| last.seq >= info.seq) {
            return; // 同一 hub 不会重发；防御性去重，不破坏序号单调。
        }
        if inner.events.len() >= RING_CAPACITY {
            inner.events.pop_front();
        }
        inner.events.push_back(info);
    }

    fn mark_overflow(&self, hub_last_seq: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.dropped_below = inner.dropped_below.max(hub_last_seq);
    }

    fn generation(&self) -> u64 {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .generation
    }
}

/// 抄写线程：排空 hub 订阅通道 → 写环；环被回收或换代次即退出。
fn collect_loop(
    weak: Weak<EventRing>,
    receiver: live2d_ai_mod_system::FrontendEventReceiver,
    generation: u64,
) {
    loop {
        let Some(ring) = weak.upgrade() else {
            return; // registry 已回收：订阅随 receiver drop 关闭。
        };
        if ring.generation() != generation {
            return; // 已换 hub，旧线程退场。
        }
        match receiver.try_recv() {
            Some(FrontendEventItem::Event(event)) => ring.push(&event),
            Some(FrontendEventItem::Overflow { lost }) => {
                let last_seq = receiver.snapshot().last_seq;
                ring.mark_overflow(last_seq);
                tracing::warn!(
                    target: "mod",
                    lost,
                    last_seq,
                    "事件环订阅通道溢出：随后续接请求将改发 resync 快照"
                );
            }
            None => {
                drop(ring);
                thread::sleep(COLLECT_INTERVAL);
            }
        }
    }
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
