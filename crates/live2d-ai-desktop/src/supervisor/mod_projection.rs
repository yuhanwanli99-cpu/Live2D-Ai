//! `AppEvent::Conversation` → Mod 事件投影（2026-10-17 从 `supervisor.rs` 拆出）。
//!
//! 拆出原因：3.0 队首第一片新增 `turn_in_flight` 标志后 `supervisor.rs` 涨到
//! 507 行，跨过「源码 ≤500 行」棘轮（`code-stats --only lines` 的 >500 计数
//! 42 → 43）。这里承接纯函数 `project_conversation_to_mod` + 它的单测，
//! **行为一行未改**。

use live2d_ai_mod_system::{FrontendEventKind, ModEventTopic};

use crate::app_event::{AppEvent, ConversationUiEvent};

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
///   `ShutdownReady` **不进入**前端通道；
/// - 返回 `(kind, epoch, session)` 三元组，`turn` 恒 `None`（主链事件尚未
///   携带 turn id；契约预留，将来在同一投影点填充）。
pub(crate) fn project_conversation_to_frontend(
    ev: &AppEvent,
) -> Option<(FrontendEventKind, u64, Option<String>)> {
    match ev {
        AppEvent::Conversation(ConversationUiEvent::UserLine {
            epoch,
            text,
            session,
        }) => Some((
            FrontendEventKind::UserLine { text: text.clone() },
            *epoch,
            session.clone(),
        )),
        // TextDelta = 「该句语音已合成完毕、即将交给播放」的整句正文——
        // 对前端来说这就是一句 Sentence（文字与声音同拍）。
        AppEvent::Conversation(ConversationUiEvent::TextDelta { epoch, text, .. }) => Some((
            FrontendEventKind::Sentence { text: text.clone() },
            *epoch,
            None,
        )),
        AppEvent::Conversation(ConversationUiEvent::VoiceStarted { epoch }) => {
            Some((FrontendEventKind::VoiceStarted, *epoch, None))
        }
        AppEvent::Conversation(ConversationUiEvent::VoiceEnded { epoch }) => {
            Some((FrontendEventKind::VoiceEnded, *epoch, None))
        }
        AppEvent::Conversation(ConversationUiEvent::NewEpoch { epoch }) => {
            Some((FrontendEventKind::NewEpoch, *epoch, None))
        }
        _ => None,
    }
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
        let (kind, epoch, session) = project_conversation_to_frontend(&ev).unwrap();
        assert_eq!(kind_str(&kind), "user_line");
        assert_eq!(epoch, 4);
        assert_eq!(session.as_deref(), Some("s-9"));
    }

    #[test]
    fn frontend_projection_maps_text_delta_to_sentence() {
        let ev = AppEvent::Conversation(ConversationUiEvent::TextDelta {
            epoch: 4,
            ts_ms: 10,
            sentence_seq: 2,
            text: "第二句".to_string(),
        });
        let (kind, epoch, session) = project_conversation_to_frontend(&ev).unwrap();
        assert_eq!(
            kind,
            FrontendEventKind::Sentence {
                text: "第二句".to_string()
            }
        );
        assert_eq!(epoch, 4);
        assert!(session.is_none());
    }

    #[test]
    fn frontend_projection_covers_voice_edges_and_new_epoch() {
        let started = AppEvent::Conversation(ConversationUiEvent::VoiceStarted { epoch: 8 });
        let (kind, epoch, _) = project_conversation_to_frontend(&started).unwrap();
        assert_eq!(kind_str(&kind), "voice_started");
        assert_eq!(epoch, 8);

        let ended = AppEvent::Conversation(ConversationUiEvent::VoiceEnded { epoch: 8 });
        let (kind, _, _) = project_conversation_to_frontend(&ended).unwrap();
        assert_eq!(kind_str(&kind), "voice_ended");

        let new_epoch = AppEvent::Conversation(ConversationUiEvent::NewEpoch { epoch: 9 });
        let (kind, epoch, _) = project_conversation_to_frontend(&new_epoch).unwrap();
        assert_eq!(kind_str(&kind), "new_epoch");
        assert_eq!(epoch, 9);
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
    #[test]
    fn frontend_projection_feeds_the_hub() {
        let hub = std::sync::Arc::new(live2d_ai_mod_system::FrontendEventHub::new());
        let rx = hub.subscribe(8);
        let events = [
            AppEvent::Conversation(ConversationUiEvent::UserLine {
                epoch: 1,
                text: "你好".to_string(),
                session: None,
            }),
            AppEvent::Conversation(ConversationUiEvent::VoiceStarted { epoch: 1 }),
            AppEvent::Conversation(ConversationUiEvent::VoiceEnded { epoch: 1 }),
        ];
        for ev in &events {
            if let Some((kind, epoch, session)) = project_conversation_to_frontend(ev) {
                hub.publish(kind, epoch, session);
            }
        }
        assert!(!hub.snapshot().voice_active);
        let item = rx.try_recv().expect("第一条是 UserLine");
        let live2d_ai_mod_system::FrontendEventItem::Event(ev) = item else {
            panic!("应为事件")
        };
        assert_eq!(ev.kind.as_str(), "user_line");
        let FrontendEventKind::UserLine { text } = ev.kind else {
            panic!("kind")
        };
        assert_eq!(text, "你好");
    }
}
