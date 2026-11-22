//! Frontend Events（通用宿主能力，desk-pet 拆分 M1，2026-11-21）。
//!
//! # 它解决什么
//!
//! 原生前端（桌宠窗）需要主链路的**对话事实**：用户说了什么、哪句正文已交给
//! 合成、语音起止、epoch 推进。此前这套事实只有宿主内部的 `AppEvent`，
//! 前端 Mod 想要就得反向依赖 desktop 私有模块——正是拆分要消灭的依赖方向。
//!
//! 本模块提供一条**通用前端事件通道**：
//!
//! - 宿主侧持 [`FrontendEventHub`]，从主链路同一个 emit 事实**投影**发布
//!   （[`FrontendEventKind`]），前端**不得**自行推断句子或播放边界；
//! - Mod 侧经 [`FrontendEvents`] 能力订阅，拿到可轮询的
//!   [`FrontendEventReceiver`]（UI 线程每帧 `try_recv`，非阻塞）；
//! - 每条事件带全序 `seq`；通道**有界**：溢出丢最旧并把「丢了多少」
//!   如实交给消费者（[`FrontendEventItem::Overflow`]），消费者必须按
//!   [`FrontendEventReceiver::snapshot`] 的权威快照 **resync**——因此
//!   `VoiceEnded` / `NewEpoch` 即使被挤掉也不会让 UI 永久卡在 Playing。
//!
//! # 事件契约
//!
//! 1. 只投影五类事实：`UserLine → Sentence → VoiceStarted → VoiceEnded` 与
//!    `Sentence → NewEpoch`（stop 路径）；`Reasoning` / `TextFallback` /
//!    内部审计事件**不进入**前端通道；
//! 2. 无订阅者时发布是 no-op（不积累 UI 队列）；订阅者 `close` 后同样不再排队；
//! 3. 快照 [`FrontendSnapshot`] 是权威状态（`voice_active` / `epoch` /
//!    `last_seq` / `session` / `turn`），事件只是增量——溢出后以快照为准；
//!    **宿主侧单调权威**（M1R3）：旧 epoch / 同 epoch 旧 turn 的事件不得
//!    改写快照身份、不得把 `voice_active` 重新置真；`session=None` 是全局
//!    桶（不清除已知 session），`turn=None` 不清除已知 turn。消费者 resync
//!    **无条件采纳**快照即可，无需自行防回退；
//! 4. `turn` 身份由宿主在同一投影点填充（supervisor 的 `UserLine` 携带
//!    turn id，投影闭包按事件维护 `(epoch, session, turn)` 身份态——
//!    见 desktop `supervisor/mod_projection.rs`）；主链未携带 turn 的事件
//!    以 `None` 投递，消费端按当前绑定解释。

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// 前端事件种类（宿主从主链事实投影；语义见模块头注）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrontendEventKind {
    /// 本轮用户输入正文（喂给模型的那一句原文；可能为空串，照发）。
    UserLine { text: String },
    /// 一句助手正文已切出、即将交给 TTS（与送 TTS 的那一句逐字相同）。
    Sentence { text: String },
    /// 本轮开始发声（首个非空 PCM 入环）。
    VoiceStarted,
    /// 声卡侧静默收尾（排空 / 被清 / 被 stop / 故障兜底）。
    VoiceEnded,
    /// 业务代次推进（stop 事务推进 epoch 后必发）。
    NewEpoch,
}

impl FrontendEventKind {
    /// 稳定字符串 id（日志 / state_json 用）。
    pub const fn as_str(&self) -> &'static str {
        match self {
            FrontendEventKind::UserLine { .. } => "user_line",
            FrontendEventKind::Sentence { .. } => "sentence",
            FrontendEventKind::VoiceStarted => "voice_started",
            FrontendEventKind::VoiceEnded => "voice_ended",
            FrontendEventKind::NewEpoch => "new_epoch",
        }
    }
}

/// 一条前端事件：全序号 + 事实。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontendEvent {
    /// hub 内全序号（从 1 起，单调递增）。
    pub seq: u64,
    /// 所属业务代次。
    pub epoch: u64,
    /// 本事件所属会话（`None` = 全局桶；宿主归一化后才投递）。
    pub session: Option<String>,
    /// 轮次身份（主链未携带时为 `None`；宿主投影点会填充 UserLine 的
    /// turn id）。
    pub turn: Option<u64>,
    /// 事实本体。
    pub kind: FrontendEventKind,
}

/// 权威最新快照（溢出 resync 的依据）。
///
/// `session` / `turn` 是**权威身份**（M1R3 宿主侧单调）：旧 epoch / 同
/// epoch 旧 turn 的事件不会改写它们；`voice_active` 也只由当前代事件推进
/// （迟到的旧 `VoiceStarted` 不能让快照回到 Playing）。溢出后消费方**无
/// 条件采纳**本快照即可，无需自行防回退。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FrontendSnapshot {
    /// 最近一条事件的 seq（0 = 尚无事件）。
    pub last_seq: u64,
    /// 当前 epoch。
    pub epoch: u64,
    /// 最近一次发布所属会话（`None` = 全局桶 / 尚无发布）。
    pub session: Option<String>,
    /// 最近一次发布所属轮次（`None` = 主链未携带）。
    pub turn: Option<u64>,
    /// 当前是否处于发声态（`VoiceStarted` 置真；`VoiceEnded` / `NewEpoch`
    /// 置假）。**权威**：即便 `VoiceEnded` 事件被溢出挤掉，这里也是收口后的值。
    pub voice_active: bool,
}

/// 消费者从通道里取到的东西：事件或溢出告知。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrontendEventItem {
    /// 一条事件。
    Event(FrontendEvent),
    /// 自上次 `try_recv` 以来通道溢出丢弃了 `lost` 条**最旧**事件。
    ///
    /// 收到它必须：① 放弃「队列里剩下的旧事件还能拼出完整状态」的假设；
    /// ② 调 [`FrontendEventReceiver::snapshot`] resync 权威状态。
    Overflow { lost: u64 },
}

struct SubState {
    queue: VecDeque<FrontendEvent>,
    /// 自上次被消费者取走以来累计溢出丢弃的条数。
    lost: u64,
    /// 订阅已关闭（消费者主动 detach）：publish 跳过并惰性回收。
    closed: bool,
}

struct Subscriber {
    capacity: usize,
    state: Mutex<SubState>,
}

impl Subscriber {
    fn push(&self, ev: FrontendEvent) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            return;
        }
        if st.queue.len() >= self.capacity {
            st.queue.pop_front();
            st.lost += 1;
        }
        st.queue.push_back(ev);
    }
}

struct HubInner {
    /// seq 分配器（M1R：**锁内**自增——与快照更新同一临界区，保证「先拿到
    /// 小 seq 的一方先更新快照」的全序；锁外 fetch_add 会让两个线程的
    /// seq 与快照推进顺序交错，快照 last_seq 可能回退）。
    next_seq: u64,
    snapshot: FrontendSnapshot,
    subscribers: Vec<Arc<Subscriber>>,
}

/// 宿主侧事件 hub：发布 + 订阅 + 权威快照。
///
/// 内部一把短锁：publish / subscribe / snapshot 都只做 O(订阅者) 的
/// 入队与字段写，不做任何回调、IO 或等待——宿主在 supervisor 的 emit
/// 路径上调用是安全的（无订阅者时接近 no-op）。
pub struct FrontendEventHub {
    inner: Mutex<HubInner>,
}

impl Default for FrontendEventHub {
    fn default() -> Self {
        Self::new()
    }
}

impl FrontendEventHub {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HubInner {
                next_seq: 0,
                snapshot: FrontendSnapshot::default(),
                subscribers: Vec::new(),
            }),
        }
    }

    /// 发布一条前端事件（宿主 emit 路径调用；无订阅者时只更新快照）。
    ///
    /// `turn` / `session` 是这条事件的**身份**（哪一轮、哪个会话）：
    /// 消费方据此隔离旧轮事件；溢出后 [`FrontendSnapshot`] 携带最近一次
    /// 发布的身份，resync 不丢上下文。
    pub fn publish(
        &self,
        kind: FrontendEventKind,
        epoch: u64,
        session: Option<String>,
        turn: Option<u64>,
    ) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.next_seq += 1;
        let seq = inner.next_seq;
        let ev = FrontendEvent {
            seq,
            epoch,
            session,
            turn,
            kind,
        };
        inner.snapshot.last_seq = seq;
        // M1R3：**宿主侧快照单调权威**。旧合同「宿主不保证单调、消费端自行
        // 防回退」废弃——那要求每个新消费者都带一套猜测逻辑，且全新订阅者
        // 没有旧绑定可比，reopen 无法保证正确。现在 hub 自己保证：
        // - 旧 epoch、或同 epoch 旧 turn 的事件**不得**改写权威身份，也
        //   **不得**把 voice_active 重新置真（迟到的旧 VoiceStarted 不能让
        //   新轮回放）。旧事件对快照完全无效（连收口也不采用——权威状态
        //   只由当前代事件推进）；
        // - `session=None` = 全局桶：**不清除**已知的 session 绑定；
        // - `turn=None`（主链未携带）：**不清除**已知的 turn 绑定。
        // 事件本身照常投递给订阅者（消费端的旧轮隔离逻辑不变）。
        let stale = epoch < inner.snapshot.epoch
            || (epoch == inner.snapshot.epoch
                && inner
                    .snapshot
                    .turn
                    .is_some_and(|cur| turn.is_some_and(|t| t < cur)));
        if !stale {
            inner.snapshot.epoch = epoch;
            if ev.session.is_some() {
                inner.snapshot.session = ev.session.clone();
            }
            if ev.turn.is_some() {
                inner.snapshot.turn = ev.turn;
            }
            match &ev.kind {
                FrontendEventKind::VoiceStarted => inner.snapshot.voice_active = true,
                // VoiceEnded / NewEpoch 都是「不再发声」的收口事实。
                FrontendEventKind::VoiceEnded | FrontendEventKind::NewEpoch => {
                    inner.snapshot.voice_active = false;
                }
                FrontendEventKind::UserLine { .. } | FrontendEventKind::Sentence { .. } => {}
            }
        }
        // 惰性回收已关闭的订阅者，避免「没人消费的窗」一直占队列。
        inner
            .subscribers
            .retain(|s| !s.state.lock().unwrap_or_else(|e| e.into_inner()).closed);
        for s in &inner.subscribers {
            s.push(ev.clone());
        }
    }

    /// 权威快照（溢出 resync 的唯一依据）。
    pub fn snapshot(&self) -> FrontendSnapshot {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot
            .clone()
    }

    /// 订阅一个有界通道（`capacity` 下限 1）。
    ///
    /// 接收端持有 hub 的 `Arc` clone：订阅生命周期独立于这次调用，
    /// Mod 的 UI 控制器可以把它存到自己的字段里。
    pub fn subscribe(self: &Arc<Self>, capacity: usize) -> FrontendEventReceiver {
        let sub = Arc::new(Subscriber {
            capacity: capacity.max(1),
            state: Mutex::new(SubState {
                queue: VecDeque::new(),
                lost: 0,
                closed: false,
            }),
        });
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subscribers
            .push(Arc::clone(&sub));
        FrontendEventReceiver {
            hub: Arc::clone(self),
            subscriber: sub,
        }
    }

    /// 当前活跃订阅者数（测试 / 可观测）。
    pub fn subscriber_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subscribers
            .len()
    }
}

/// Mod 侧的可轮询接收端（UI 线程每帧 `try_recv`，非阻塞）。
///
/// 不实现阻塞 recv：前端消费节奏就是帧循环，轮询语义最简单也最诚实。
pub struct FrontendEventReceiver {
    hub: Arc<FrontendEventHub>,
    subscriber: Arc<Subscriber>,
}

impl FrontendEventReceiver {
    /// 取一条：先结算溢出告知（若有），再出队最旧事件；空返回 `None`。
    pub fn try_recv(&self) -> Option<FrontendEventItem> {
        let mut st = self
            .subscriber
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if st.closed {
            return None;
        }
        if st.lost > 0 {
            let lost = st.lost;
            st.lost = 0;
            return Some(FrontendEventItem::Overflow { lost });
        }
        st.queue.pop_front().map(FrontendEventItem::Event)
    }

    /// 权威快照（转发 hub；溢出后必须以它 resync）。
    pub fn snapshot(&self) -> FrontendSnapshot {
        self.hub.snapshot()
    }

    /// 关闭订阅：此后 publish 不再为它排队（「窗没开就不积累队列」的落地），
    /// 并把它从 hub 的订阅者表**当场移除**（M1R：不等下次 publish 惰性回收）。
    ///
    /// 关闭后 `try_recv` 恒 `None`；剩余未消费事件被放弃（调用方负责先收口）。
    pub fn close(&self) {
        {
            let mut st = self
                .subscriber
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            st.closed = true;
            st.queue.clear();
            st.lost = 0;
        }
        // 当场出列：hub 持有我们的 Arc（指针同一），按身份移除。
        let mut inner = self.hub.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .subscribers
            .retain(|s| !Arc::ptr_eq(s, &self.subscriber));
    }
}

/// M1R：接收端被丢弃 = 订阅自动关闭并出列（不依赖「下一次 publish 惰性回收」）。
///
/// UI 控制器换代 / drop 时，hub 的订阅者表立刻少一个死条目；即便此后再无
/// publish（进程静默），也不会留下「看起来还在收事件」的残留。
impl Drop for FrontendEventReceiver {
    fn drop(&mut self) {
        self.close();
    }
}

/// Frontend Events 能力句柄（注入 [`crate::services::ModServices`]）。
///
/// 默认 `disabled`：`subscribe` 返回 `None`，Mod 必须把「订阅不到前端事件」
/// 如实当能力缺失处理（`host_capability_unavailable`），不假装有事件流。
#[derive(Clone)]
pub struct FrontendEvents {
    hub: Option<Arc<FrontendEventHub>>,
}

impl FrontendEvents {
    /// 未注入的空实现。
    pub fn disabled() -> Self {
        Self { hub: None }
    }

    /// 由宿主注入真实 hub。
    pub fn new(hub: Arc<FrontendEventHub>) -> Self {
        Self { hub: Some(hub) }
    }

    /// 该能力是否可用。
    pub fn enabled(&self) -> bool {
        self.hub.is_some()
    }

    /// 订阅一个有界通道；未注入返回 `None`。
    pub fn subscribe(&self, capacity: usize) -> Option<FrontendEventReceiver> {
        let hub = self.hub.as_ref()?;
        Some(hub.subscribe(capacity))
    }
}

#[cfg(test)]
#[path = "frontend_tests.rs"]
mod tests;
