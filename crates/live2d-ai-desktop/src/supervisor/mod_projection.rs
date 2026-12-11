//! `AppEvent::Conversation` → Mod 事件投影（2026-10-17 从 `supervisor.rs` 拆出）。
//!
//! 拆出原因：3.0 队首第一片新增 `turn_in_flight` 标志后 `supervisor.rs` 涨到
//! 507 行，跨过「源码 ≤500 行」棘轮（`code-stats --only lines` 的 >500 计数
//! 42 → 43）。这里承接纯函数 `project_conversation_to_mod` + 它的单测，
//! **行为一行未改**。

use live2d_ai_mod_system::{FrontendEventKind, ModEventTopic};

use crate::app_event::{AppEvent, ConversationUiEvent, RootFact};

/// 把 `AppEvent::Conversation` 投影为对应的 Mod 事件（纯函数，便于单测）。
///
/// 返回 `Some((ModEventTopic, payload))` 时，调用方经 `mod_events` 桥（`dispatch_event`）
/// 投递给 Mod worker。三变体：
/// - `TextDelta` → `ModEventTopic::TextDelta`（payload = 增量文本）;
/// - `VoiceStarted` → `ModEventTopic::VoiceStarted`（payload = epoch 字符串）;
/// - `VoiceEnded` → `ModEventTopic::VoiceEnded`（payload = epoch 字符串）。
///
/// 非 Conversation 变体（Render / RootAudit / Tray / ShutdownReady）返回 `None`，
/// 因为 Mod 事件主题只覆盖对话/动作生命周期（见 topics.rs）。
pub(crate) fn project_conversation_to_mod(ev: &AppEvent) -> Option<(ModEventTopic, String)> {
    match ev {
        AppEvent::Conversation(ConversationUiEvent::TextDelta { text, .. }) => {
            Some((ModEventTopic::TextDelta, text.clone()))
        }
        AppEvent::Conversation(ConversationUiEvent::VoiceStarted { epoch }) => {
            Some((ModEventTopic::VoiceStarted, epoch.to_string()))
        }
        AppEvent::Conversation(ConversationUiEvent::VoiceEnded { epoch }) => {
            Some((ModEventTopic::VoiceEnded, epoch.to_string()))
        }
        _ => None,
    }
}

/// `AppEvent::Conversation` → 通用前端事件投影（desk-pet 拆分 M1，2026-11-21）。
///
/// 与 [`project_conversation_to_mod`] 的分工：那边是「Mod worker 的 topic 通道」
///（记忆 / 人设等 Mod 消费）；这边是「原生前端的对话事实流」
///（[`FrontendEventHub`] → 桌宠 UI 线程），从**同一个 emit 事实**投影，
/// 前端不自行推断句子或播放边界。
///
/// 契约（mod-system `frontend.rs` 模块头注）：
/// - 只投影五类：`UserLine` / `TextDelta`（→ Sentence）/ `VoiceStarted` /
///   `VoiceEnded` / `NewEpoch`；
/// - `ReasoningDelta` / `TextFallback` / `ActionCue` / `RootAudit` /
///   `ShutdownReady` **不进入**前端通道。
///
/// # 事件身份（M1R）
///
/// 每条前端事件都要携带正确的 `session` / `turn` / `epoch`：
/// - `UserLine` 是主链事件里**唯一**自带完整身份的地方（`turn` 由
///   `emit_user_line` 从 run 循环的 turn 计数传入）；
/// - 其余四类事件在 AppEvent 上没有会话 / 轮次字段，身份由
///   [`FrontendIdentity`] 维护：`UserLine` 到达时刷新，此后同轮事件
///   （Sentence / Voice 边沿）都带上它；`NewEpoch` **不清除**——它之后
///   的 `VoiceEnded` 仍属于刚被打断的那一轮，下一轮 `UserLine` 会整体
///   覆盖。该状态由 emit 包装方（`cli_entry` 的 emit 闭包）持有，与
///   supervisor 同线程调用，无竞态。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FrontendFact {
    pub kind: FrontendEventKind,
    pub epoch: u64,
    /// 事件**自带**的会话（仅 `UserLine` 有值；其余为 `None`，由身份态填充）。
    pub session: Option<String>,
    /// 事件**自带**的轮次（仅 `UserLine` 有值；其余为 `None`，由身份态填充）。
    pub turn: Option<u64>,
}

/// 前端事件身份跟踪态（emit 包装方持有；`UserLine` 刷新，见模块头注）。
///
/// **D4（2026-11-25）**：`turn` 不再从主链事件读，而是本结构自己数。
/// 理由——原实现为让前端拿到轮次身份，给主链事件枚举 `ConversationUiEvent::
/// UserLine` 加了 `turn` 字段并透到 WS 帧 `turn_id`，而该字段在 Flutter 侧
/// 实测 **0 处消费**。身份是**投影层**的事，不该改写主链事实。
///
/// 计数语义：每次 `UserLine` 自增一次，从 1 起——与 supervisor 的
/// `TurnStarted` 计数同源同值（都是「本轮是第几轮」），但**互不依赖**。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct FrontendIdentity {
    pub turn: Option<u64>,
    pub session: Option<String>,
    /// 已完成绑定的轮数（`UserLine` 到达时 +1，成为新 `turn`）。
    pub turns_seen: u64,
    reply: String,
    reply_revision: u64,
}

pub(crate) fn project_conversation_to_frontend(ev: &AppEvent) -> Option<FrontendFact> {
    match ev {
        // D4：`UserLine` 只给会话；**轮次由投影层自增**（见 `publish_frontend_event`）。
        AppEvent::Conversation(ConversationUiEvent::UserLine {
            epoch,
            text,
            session,
        }) => Some(FrontendFact {
            kind: FrontendEventKind::UserLine { text: text.clone() },
            epoch: *epoch,
            session: session.clone(),
            turn: None,
        }),
        // TextDelta = 「该句语音已合成完毕、即将交给播放」的整句正文——
        // 对前端来说这就是一句 Sentence（文字与声音同拍）。
        AppEvent::Conversation(ConversationUiEvent::TextDelta { epoch, text, .. }) => {
            Some(FrontendFact {
                kind: FrontendEventKind::Sentence { text: text.clone() },
                epoch: *epoch,
                session: None,
                turn: None,
            })
        }
        AppEvent::Conversation(ConversationUiEvent::VoiceStarted { epoch }) => Some(FrontendFact {
            kind: FrontendEventKind::VoiceStarted,
            epoch: *epoch,
            session: None,
            turn: None,
        }),
        AppEvent::Conversation(ConversationUiEvent::VoiceEnded { epoch }) => Some(FrontendFact {
            kind: FrontendEventKind::VoiceEnded,
            epoch: *epoch,
            session: None,
            turn: None,
        }),
        AppEvent::Conversation(ConversationUiEvent::NewEpoch { epoch }) => Some(FrontendFact {
            kind: FrontendEventKind::NewEpoch,
            epoch: *epoch,
            session: None,
            turn: None,
        }),
        _ => None,
    }
}

/// 把一条 `AppEvent` 投影并发布到前端 hub（emit 包装方的唯一入口）。
///
/// - `UserLine`：用事件自带身份刷新 `identity`，再发布；
/// - 其余：用 `identity` 当前值补齐 session / turn 后发布
///   （AppEvent 上没有这些字段，见 [`FrontendFact`] 头注）。
///
/// emit 闭包在 supervisor 线程上被调用，`identity` 是该闭包的私有状态
///（`Mutex` 只为满足 `Fn + Sync`），无跨线程竞态。
pub(crate) fn publish_frontend_event(
    hub: &live2d_ai_mod_system::FrontendEventHub,
    ev: &AppEvent,
    identity: &std::sync::Mutex<FrontendIdentity>,
) {
    let mut id = identity.lock().unwrap_or_else(|e| e.into_inner());
    match ev {
        AppEvent::Conversation(ConversationUiEvent::ReplyDelta { epoch, text, .. }) => {
            if id.turn.is_some() && !text.is_empty() {
                const LIMIT: usize = 64 * 1024;
                let available = LIMIT.saturating_sub(id.reply.len());
                let bytes = text.floor_char_boundary(available.min(text.len()));
                if bytes > 0 {
                    id.reply.push_str(&text[..bytes]);
                    publish_reply(hub, &mut id, *epoch, false);
                }
            }
            return;
        }
        AppEvent::RootAudit(RootFact::GenerationFinished { epoch, .. })
        | AppEvent::Conversation(ConversationUiEvent::NewEpoch { epoch }) => {
            if !id.reply.is_empty() {
                publish_reply(hub, &mut id, *epoch, true);
                id.reply.clear();
            }
        }
        _ => {}
    }
    let Some(mut fact) = project_conversation_to_frontend(ev) else {
        return;
    };
    if matches!(fact.kind, FrontendEventKind::UserLine { .. }) {
        // D4：轮次在这里自增（不再从主链事件读）。`turns_seen` 跨轮保留，
        // 所以切会话后仍单调，不会与旧轮的 turn 撞号。
        id.turns_seen = id.turns_seen.saturating_add(1);
        fact.turn = Some(id.turns_seen);
        id.turn = fact.turn;
        id.reply.clear();
        id.reply_revision = 0;
        id.session = fact.session.clone();
    } else {
        fact.session = id.session.clone();
        fact.turn = id.turn;
    }
    hub.publish(fact.kind, fact.epoch, fact.session, fact.turn);
}

fn publish_reply(
    hub: &live2d_ai_mod_system::FrontendEventHub,
    id: &mut FrontendIdentity,
    epoch: u64,
    ended: bool,
) {
    id.reply_revision += 1;
    hub.publish(
        FrontendEventKind::ReplyProgress {
            text: id.reply.clone(),
            revision: id.reply_revision,
            ended,
        },
        epoch,
        id.session.clone(),
        id.turn,
    );
}

#[cfg(test)]
#[test]
fn reply_progress_is_versioned_and_keeps_sentence_events_compatible() {
    let hub = std::sync::Arc::new(live2d_ai_mod_system::FrontendEventHub::default());
    let receiver = hub.subscribe(8);
    let state = std::sync::Mutex::default();
    let send = |event| publish_frontend_event(&hub, &event, &state);
    send(AppEvent::Conversation(ConversationUiEvent::UserLine {
        epoch: 1,
        session: None,
        text: "你好".into(),
    }));
    for text in ["你", "好"] {
        send(AppEvent::Conversation(ConversationUiEvent::ReplyDelta {
            epoch: 1,
            ts_ms: 0,
            text: text.into(),
        }));
    }
    send(AppEvent::RootAudit(RootFact::GenerationFinished {
        epoch: 1,
        completed: true,
    }));
    let kinds = std::iter::from_fn(|| receiver.try_recv())
        .filter_map(|item| match item {
            live2d_ai_mod_system::FrontendEventItem::Event(event) => Some(event.kind),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(
        matches!(&kinds[1], FrontendEventKind::ReplyProgress { text, revision:1, ended:false } if text == "你")
    );
    assert!(
        matches!(&kinds[3], FrontendEventKind::ReplyProgress { text, revision:3, ended:true } if text == "你好")
    );
}

/// `project_conversation_to_mod` 投影语义（AppEvent::Conversation → ModEventTopic）。
#[cfg(test)]
mod tests_mod_projections {
    use super::*;

    #[test]
    fn text_delta_projects_to_text_delta_with_payload() {
        let ev = AppEvent::Conversation(ConversationUiEvent::TextDelta {
            epoch: 3,
            ts_ms: 42,
            sentence_seq: 1,
            text: "你好".to_string(),
        });
        assert_eq!(
            project_conversation_to_mod(&ev),
            Some((ModEventTopic::TextDelta, "你好".to_string()))
        );
    }

    #[test]
    fn voice_started_projects_with_epoch_payload() {
        let ev = AppEvent::Conversation(ConversationUiEvent::VoiceStarted { epoch: 7 });
        assert_eq!(
            project_conversation_to_mod(&ev),
            Some((ModEventTopic::VoiceStarted, "7".to_string()))
        );
    }

    #[test]
    fn voice_ended_projects_with_epoch_payload() {
        let ev = AppEvent::Conversation(ConversationUiEvent::VoiceEnded { epoch: 9 });
        assert_eq!(
            project_conversation_to_mod(&ev),
            Some((ModEventTopic::VoiceEnded, "9".to_string()))
        );
    }

    #[test]
    fn non_conversation_events_yield_none() {
        // 2026-09-11：`AppEvent::Render` 已随动作系统删除。
        // 2026-10-01（W2-B）：`AppEvent::Tray(PetUserEvent)` 随原生壳移出而删除，
        // 这里改用剩下的两个非 Conversation 变体覆盖同一「不应投影」语义。
        let audit = AppEvent::RootAudit(crate::app_event::RootFact::Dropped);
        let cleared = AppEvent::RootAudit(crate::app_event::RootFact::PlaybackCleared { epoch: 1 });
        let shutdown = AppEvent::ShutdownReady;
        for ev in [audit, cleared, shutdown] {
            assert_eq!(
                project_conversation_to_mod(&ev),
                None,
                "非 Conversation 事件不应投影"
            );
            assert_eq!(
                project_conversation_to_frontend(&ev),
                None,
                "非 Conversation 事件不应进入前端通道"
            );
        }
    }

    // ---------------- 前端投影（M1）----------------

    fn kind_str(kind: &FrontendEventKind) -> &'static str {
        kind.as_str()
    }

    #[test]
    fn frontend_projection_covers_user_line_with_session() {
        let ev = AppEvent::Conversation(ConversationUiEvent::UserLine {
            epoch: 4,
            text: "喂".to_string(),
            session: Some("s-9".to_string()),
        });
        let fact = project_conversation_to_frontend(&ev).unwrap();
        assert_eq!(kind_str(&fact.kind), "user_line");
        assert_eq!(fact.epoch, 4);
        assert_eq!(fact.session.as_deref(), Some("s-9"));
        // D4（2026-11-25）：投影层**不**从事件读 turn——事件上没有这个字段了。
        // 轮次由 `publish_frontend_event` 自增生成（见下一条断言）。
        assert_eq!(fact.turn, None, "UserLine 不再携带轮次序号");
    }

    /// D4：轮次由投影层自增，**与主链事件无关**；跨轮单调、从 1 起。
    #[test]
    fn frontend_turn_is_generated_by_projection_not_by_the_event() {
        let hub = std::sync::Arc::new(live2d_ai_mod_system::FrontendEventHub::new());
        let rx = hub.subscribe(16);
        let identity = std::sync::Mutex::new(FrontendIdentity::default());
        for text in ["第一轮", "第二轮", "第三轮"] {
            let ev = AppEvent::Conversation(ConversationUiEvent::UserLine {
                epoch: 1,
                text: text.to_string(),
                session: None,
            });
            publish_frontend_event(&hub, &ev, &identity);
        }
        let mut turns = Vec::new();
        while let Some(item) = rx.try_recv() {
            if let live2d_ai_mod_system::FrontendEventItem::Event(e) = item {
                turns.push(e.turn);
            }
        }
        assert_eq!(
            turns,
            vec![Some(1), Some(2), Some(3)],
            "每次 UserLine 自增一次，从 1 起"
        );
    }

    #[test]
    fn frontend_projection_maps_text_delta_to_sentence() {
        let ev = AppEvent::Conversation(ConversationUiEvent::TextDelta {
            epoch: 4,
            ts_ms: 10,
            sentence_seq: 2,
            text: "第二句".to_string(),
        });
        let fact = project_conversation_to_frontend(&ev).unwrap();
        assert_eq!(
            fact.kind,
            FrontendEventKind::Sentence {
                text: "第二句".to_string()
            }
        );
        assert_eq!(fact.epoch, 4);
        assert!(fact.session.is_none());
        assert!(
            fact.turn.is_none(),
            "TextDelta 本体不带身份，由 identity 填"
        );
    }

    #[test]
    fn frontend_projection_covers_voice_edges_and_new_epoch() {
        let started = AppEvent::Conversation(ConversationUiEvent::VoiceStarted { epoch: 8 });
        let fact = project_conversation_to_frontend(&started).unwrap();
        assert_eq!(kind_str(&fact.kind), "voice_started");
        assert_eq!(fact.epoch, 8);

        let ended = AppEvent::Conversation(ConversationUiEvent::VoiceEnded { epoch: 8 });
        let fact = project_conversation_to_frontend(&ended).unwrap();
        assert_eq!(kind_str(&fact.kind), "voice_ended");

        let new_epoch = AppEvent::Conversation(ConversationUiEvent::NewEpoch { epoch: 9 });
        let fact = project_conversation_to_frontend(&new_epoch).unwrap();
        assert_eq!(kind_str(&fact.kind), "new_epoch");
        assert_eq!(fact.epoch, 9);
    }

    /// Reasoning / TextFallback / ActionCue 是「思考 / 失败兜底 / 表演 cue」，
    /// 按契约**不进入**前端通道（桌宠只关心用户句、配音句与语音边沿）。
    #[test]
    fn frontend_projection_excludes_reasoning_fallback_and_cues() {
        let reasoning = AppEvent::Conversation(ConversationUiEvent::ReasoningDelta {
            epoch: 1,
            ts_ms: 1,
            text: "思考".to_string(),
        });
        assert!(project_conversation_to_frontend(&reasoning).is_none());

        let fallback = AppEvent::Conversation(ConversationUiEvent::TextFallback {
            epoch: 1,
            ts_ms: 1,
            text: "整段兜底".to_string(),
        });
        assert!(project_conversation_to_frontend(&fallback).is_none());

        let cue = AppEvent::Conversation(ConversationUiEvent::ActionCue {
            epoch: 1,
            ts_ms: 1,
            covers_upto_seq: 1,
            cues: Vec::new(),
        });
        assert!(project_conversation_to_frontend(&cue).is_none());
    }

    /// 投影直接喂 hub：seq 单调、快照随发布收口（接线语义的最小闭环）。
    /// M1R：经 `publish_frontend_event` 发布，Sentence/Voice 边沿带上
    /// UserLine 锚定的 (session, turn) 身份。
    #[test]
    fn frontend_projection_feeds_the_hub_with_identity() {
        let hub = std::sync::Arc::new(live2d_ai_mod_system::FrontendEventHub::new());
        let rx = hub.subscribe(8);
        let identity = std::sync::Mutex::new(FrontendIdentity::default());
        let events = [
            AppEvent::Conversation(ConversationUiEvent::UserLine {
                epoch: 1,
                text: "你好".to_string(),
                session: Some("s-1".to_string()),
            }),
            AppEvent::Conversation(ConversationUiEvent::VoiceStarted { epoch: 1 }),
            AppEvent::Conversation(ConversationUiEvent::VoiceEnded { epoch: 1 }),
        ];
        for ev in &events {
            publish_frontend_event(&hub, ev, &identity);
        }
        assert!(!hub.snapshot().voice_active);
        // 快照携带最近一次发布的身份（溢出 resync 不丢上下文）。
        let snap = hub.snapshot();
        assert_eq!(snap.session.as_deref(), Some("s-1"));
        // D4：turn 由投影层自增，首轮 = 1（不再从事件读 5）。
        assert_eq!(snap.turn, Some(1));

        // 事件逐一携带身份：UserLine 自带；Voice 边沿由 identity 补齐。
        let items: Vec<_> = {
            let mut v = Vec::new();
            while let Some(item) = rx.try_recv() {
                v.push(item);
            }
            v
        };
        assert_eq!(items.len(), 3);
        let ev0 = match &items[0] {
            live2d_ai_mod_system::FrontendEventItem::Event(e) => e,
            _ => panic!("应为事件"),
        };
        assert_eq!(ev0.kind.as_str(), "user_line");
        assert_eq!(ev0.session.as_deref(), Some("s-1"));
        // D4：首轮 turn = 1（投影层自增，不再由事件携带）。
        assert_eq!(ev0.turn, Some(1));
        let ev1 = match &items[1] {
            live2d_ai_mod_system::FrontendEventItem::Event(e) => e,
            _ => panic!("应为事件"),
        };
        assert_eq!(ev1.kind.as_str(), "voice_started");
        assert_eq!(
            ev1.session.as_deref(),
            Some("s-1"),
            "VoiceStarted 必须带上 UserLine 锚定的会话身份"
        );
        // D4：VoiceStarted 由 identity 补齐轮次身份；首轮 = 1。
        assert_eq!(ev1.turn, Some(1), "VoiceStarted 必须带上轮次身份");
    }

    /// 新一轮 UserLine 覆盖身份：旧轮事件不再混进新会话的标签。
    #[test]
    fn frontend_identity_is_replaced_by_the_next_user_line() {
        let hub = std::sync::Arc::new(live2d_ai_mod_system::FrontendEventHub::new());
        let identity = std::sync::Mutex::new(FrontendIdentity::default());
        let seq_events = [
            (
                ConversationUiEvent::UserLine {
                    epoch: 1,
                    text: "A 轮".to_string(),
                    session: Some("session-a".to_string()),
                },
                "user_line",
            ),
            (ConversationUiEvent::NewEpoch { epoch: 2 }, "new_epoch"),
            (ConversationUiEvent::VoiceEnded { epoch: 2 }, "voice_ended"),
            (
                ConversationUiEvent::UserLine {
                    epoch: 2,
                    text: "B 轮".to_string(),
                    session: Some("session-b".to_string()),
                },
                "user_line",
            ),
            (
                ConversationUiEvent::VoiceStarted { epoch: 2 },
                "voice_started",
            ),
        ];
        for (ui, _) in &seq_events {
            publish_frontend_event(&hub, &AppEvent::Conversation(ui.clone()), &identity);
        }
        // NewEpoch 之后的 VoiceEnded 仍属于旧轮（turn 1 / session-a）；
        // 新一轮 UserLine 之后的 VoiceStarted 带新身份（turn 2 / session-b）。
        let snap = hub.snapshot();
        assert_eq!(snap.session.as_deref(), Some("session-b"));
        assert_eq!(snap.turn, Some(2));
        assert!(snap.voice_active);

        // 再从事件流逐条核对（新订阅收不到历史，改由 hub 重新发布一轮）。
        let hub2 = std::sync::Arc::new(live2d_ai_mod_system::FrontendEventHub::new());
        let identity2 = std::sync::Mutex::new(FrontendIdentity::default());
        let rx2 = hub2.subscribe(16);
        for (ui, _) in &seq_events {
            publish_frontend_event(&hub2, &AppEvent::Conversation(ui.clone()), &identity2);
        }
        let mut saw: Vec<(String, Option<String>, Option<u64>)> = Vec::new();
        while let Some(item) = rx2.try_recv() {
            if let live2d_ai_mod_system::FrontendEventItem::Event(e) = item {
                saw.push((e.kind.as_str().to_string(), e.session.clone(), e.turn));
            }
        }
        assert_eq!(
            saw,
            vec![
                (
                    "user_line".to_string(),
                    Some("session-a".to_string()),
                    Some(1)
                ),
                (
                    "new_epoch".to_string(),
                    Some("session-a".to_string()),
                    Some(1)
                ),
                (
                    "voice_ended".to_string(),
                    Some("session-a".to_string()),
                    Some(1)
                ),
                (
                    "user_line".to_string(),
                    Some("session-b".to_string()),
                    Some(2)
                ),
                (
                    "voice_started".to_string(),
                    Some("session-b".to_string()),
                    Some(2)
                ),
            ],
            "每条事件的身份必须与所属轮次一致"
        );
    }
}
