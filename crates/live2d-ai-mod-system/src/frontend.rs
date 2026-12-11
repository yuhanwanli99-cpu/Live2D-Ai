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
//!    **宿主侧单调权威**（M1R3 立、M1R4 补齐）。事件对快照分四类处置：
//!    - **stale**（epoch 更旧 / 同 epoch 旧 turn）：完全无效；
//!    - **foreign**（同 epoch、**显式会话与已绑定会话不同**——含同 turn
//!      串台、含缺 turn 的异会话事件）：完全无效，连 `VoiceEnded` /
//!      `NewEpoch` 的收口也不得作用于当前会话（会话隔离优先）；
//!    - **turn advance**（事件携带**新 turn**：大于快照绑定，或快照尚未
//!      绑定）：权威轮次起点（只有 `UserLine` 携带 turn）——**整体重绑**：
//!      `session = 事件会话`（`None` = 全局桶，**清除**命名会话绑定）、
//!      `turn = 新 turn`；
//!    - **unproven**（同 epoch、事件缺 turn、快照已绑定 turn）：无法证明
//!      属于当前轮——不得改写身份、不得开嗓；收口事实（`VoiceEnded` /
//!      `NewEpoch`）仍采纳（全局桶的收口不能把 UI 永久卡在 Playing）。
//!
//!    其余事件（同轮 / 无轮且无绑定）：生效但**不清除**已知绑定；事件侧
//!    `session=None` 是**全局桶**、`turn=None` 是主链未携带。快照侧
//!    `None` 一律 = **尚无绑定**（见 [`FrontendSnapshot`] 的统一口径；
//!    唯一能让快照回到「无会话绑定」的是**权威新 turn 的全局桶事件**）。
//!    消费者 resync **无条件采纳**快照即可，无需自行防回退；
//! 4. `turn` 身份由宿主在同一投影点填充（supervisor 的 `UserLine` 携带
//!    turn id，投影闭包按事件维护 `(epoch, session, turn)` 身份态——
//!    见 desktop `supervisor/mod_projection.rs`）；主链未携带 turn 的事件
//!    以 `None` 投递，宿主侧按第 3 条处置，消费端按当前绑定解释。

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// 前端事件种类（宿主从主链事实投影；语义见模块头注）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrontendEventKind {
    /// 本轮用户输入正文（喂给模型的那一句原文；可能为空串，照发）。
    UserLine { text: String },
    /// 一句助手正文已切出、即将交给 TTS（与送 TTS 的那一句逐字相同）。
    Sentence { text: String },
    /// 新客户端可在句子合成之前展示当前轮的正文。
    ReplyProgress {
        text: String,
        revision: u64,
        ended: bool,
    },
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
            FrontendEventKind::ReplyProgress { .. } => "reply_progress",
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
    /// 本事件所属会话（`None` = **全局桶**：宿主归一化后未归属任何会话的
    /// 全局事实）。普通事件生效但**不改写**快照的已知会话绑定；唯一的
    /// 例外是**携带新 turn 的权威 `UserLine`**——它把绑定整体重绑到全局桶
    ///（清除命名会话），见模块头注第 3 条。
    pub session: Option<String>,
    /// 轮次身份（`None` = 主链未携带；不改写快照的已知 turn 绑定）。
    pub turn: Option<u64>,
    /// 事实本体。
    pub kind: FrontendEventKind,
}

/// 权威最新快照（溢出 resync 的依据）。
///
/// **身份字段的统一口径（M1R4R）**：`session` 的三态由 `(session, turn)`
/// 共同表达，事件侧与快照侧同一套：
/// - `(None, None)` = **Unbound**（尚无绑定）；
/// - `(None, Some(_))` = **Global**（全局桶轮次：turn 只由 UserLine 建立，
///   它同时决定会话；`session=None` + 已知 turn 只可能是全局轮）；
/// - `(Some(s), _)` = **Named(s)**。
///
/// 事件侧 `session=None` 不是「清除」指令：普通事件生效但不改写已知会话；
/// 只有**权威新 turn 的 UserLine**（`session=None`）把绑定整体重绑为 Global。
/// `turn=None` 表示主链未携带轮次，不改写已知 turn。补充：非 UserLine 事件
/// 在 **Unbound** 状态下允许补绑会话（兼容历史匿名开场），但 turn 只能由
/// UserLine 绑定/推进——这是有意的窄口径，不是「任何事件都能绑定身份」。
///
/// 身份是**权威**的（M1R3 起宿主侧单调）：旧 epoch / 同 epoch 旧 turn /
/// 显式异会话（含同 turn 串台与缺 turn 的异会话事件）都不会改写它们；
/// 缺 turn 且无法证明属于当前轮的事件同样不改写（M1R4）。`voice_active`
/// 也只由当前权威事件推进（迟到的旧 `VoiceStarted` 不能让快照回到
/// Playing）。唯一能把 `session` 置回 `None` 的是**权威新 turn 的全局桶
/// `UserLine`**（A→全局新 turn）。溢出后消费方**无条件采纳**本快照即可，
/// 无需自行防回退。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FrontendSnapshot {
    /// 最近一条事件的 seq（0 = 尚无事件）。
    pub last_seq: u64,
    /// 当前 epoch。
    pub epoch: u64,
    /// 当前权威会话绑定（`None` 需结合 `turn` 解读：`(None,None)`=Unbound、
    /// `(None,Some)`=Global；普通匿名事件不改写已知会话）。
    pub session: Option<String>,
    /// 当前权威轮次绑定（`None` = **尚无绑定**；缺 turn 的事件不改写它）。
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

/// 会话绑定的内部判别（M1R4R）：公开字段 `session: Option<String>` 把
/// **尚无绑定**与**全局桶**都表示成 `None`，无法区分「全局轮里的命名事件
/// 是串台」与「尚未绑定、可以接受命名事件」。这里保存三态，公开快照仍是
/// `Option<String>`（`Named` → `Some`，其余 → `None`），不改公共布局。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum SessionBinding {
    #[default]
    Unbound,
    Global,
    Named(String),
}

struct HubInner {
    /// seq 分配器（M1R：**锁内**自增——与快照更新同一临界区，保证「先拿到
    /// 小 seq 的一方先更新快照」的全序；锁外 fetch_add 会让两个线程的
    /// seq 与快照推进顺序交错，快照 last_seq 可能回退）。
    next_seq: u64,
    snapshot: FrontendSnapshot,
    /// 三态会话绑定（见 [`SessionBinding`]；`snapshot.session` 是它的投影）。
    binding: SessionBinding,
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
                binding: SessionBinding::Unbound,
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
        // **宿主侧快照单调权威**（M1R3 立、M1R4/M1R4R 补齐）。判定顺序：
        // 1. stale：epoch 更旧，或同 epoch 且 turn 更旧 → 完全无效；
        // 2. 非 UserLine 携带**未来 turn**：turn 只有权威 UserLine 能推进，
        //    其余事件带更高 turn 一律隔离（不得重绑 / 开嗓 / 收口）；
        // 3. foreign：显式命名会话与当前绑定不符（同 turn 串台、缺 turn 的
        //    异会话事件、**全局桶里的命名事件**）→ 完全无效（含收口）；
        // 4. turn advance：**只有 UserLine** 携带新 turn（> 绑定，或绑定仍
        //    为 None）→ 整体重绑（session=None → 全局桶并清除命名会话）；
        // 5. unproven：同 epoch、缺 turn、已绑定 turn → 身份不动、开嗓拒绝，
        //    收口事实仍采纳（全局桶事件不能把 UI 卡在 Playing）。
        // 其余事件生效但不改写 / 不清除已知绑定。
        let is_user_line = matches!(&ev.kind, FrontendEventKind::UserLine { .. });
        let stale = epoch < inner.snapshot.epoch
            || (epoch == inner.snapshot.epoch
                && inner
                    .snapshot
                    .turn
                    .is_some_and(|cur| turn.is_some_and(|t| t < cur)));
        let turn_advance =
            is_user_line && turn.is_some_and(|t| inner.snapshot.turn.is_none_or(|cur| t > cur));
        // 非 UserLine 事件只能作用于**当前权威身份**：携带不同 turn（无论更高
        // 还是更高 epoch 下的更低 turn）一律隔离——不得借高 epoch 整体重绑 /
        // 回退 turn / 开嗓。
        let turn_mismatch = !is_user_line && turn.is_some() && inner.snapshot.turn != turn;
        let foreign = !stale
            && !turn_advance
            && !turn_mismatch
            && match (&ev.session, &inner.binding) {
                (Some(s), SessionBinding::Named(cur)) => s != cur,
                // 全局桶轮次里的命名事件：不属于全局桶，按串台隔离。
                (Some(_), SessionBinding::Global) => true,
                _ => false,
            };
        let unproven = !stale
            && !foreign
            && !turn_mismatch
            && !turn_advance
            && inner.snapshot.turn.is_some()
            && turn.is_none();
        if !stale && !foreign && !turn_mismatch {
            // epoch 单调前进（NewEpoch 等换代事实仍生效）。
            inner.snapshot.epoch = epoch;
            if turn_advance {
                // 权威新轮（只有 UserLine）：整体重绑，session=None → 全局桶。
                inner.binding = match &ev.session {
                    Some(s) => SessionBinding::Named(s.clone()),
                    None => SessionBinding::Global,
                };
                inner.snapshot.session = ev.session.clone();
                inner.snapshot.turn = turn;
            } else if !unproven {
                // 非 UserLine 只能**补绑**空会话，不能覆盖已知绑定；turn 只能
                // 由 UserLine 绑定/推进（这里不再写 snapshot.turn）。
                if let (Some(s), SessionBinding::Unbound) = (&ev.session, &inner.binding) {
                    inner.binding = SessionBinding::Named(s.clone());
                    inner.snapshot.session = ev.session.clone();
                }
            }
            match &ev.kind {
                FrontendEventKind::VoiceStarted if !unproven => {
                    inner.snapshot.voice_active = true;
                }
                // 缺 turn（unproven）或非权威高 turn：开嗓拒绝。
                FrontendEventKind::VoiceStarted => {}
                // VoiceEnded / NewEpoch 都是「不再发声」的收口事实。
                FrontendEventKind::VoiceEnded | FrontendEventKind::NewEpoch => {
                    inner.snapshot.voice_active = false;
                }
                FrontendEventKind::UserLine { .. }
                | FrontendEventKind::Sentence { .. }
                | FrontendEventKind::ReplyProgress { .. } => {}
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
#[cfg(test)]
#[path = "frontend_tests_m1r4.rs"]
mod tests_m1r4;
