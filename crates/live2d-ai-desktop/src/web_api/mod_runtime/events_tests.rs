//! 事件环单测：快照/事件投影、容量、续接覆盖判定。
//!
//! 这里直接驱动 EventRing（不启抄写线程）验证「环内覆盖 / 缺口 / 淘汰」；
//! 订阅 hub 的那条异步路径只在 attach 用例里验一次（等最多 2s 直到 seq 到位）。

use std::sync::Arc;
use std::time::{Duration, Instant};

use live2d_ai_mod_system::{FrontendEventHub, FrontendEventKind};

use super::*;

fn event(seq: u64) -> FrontendEvent {
    FrontendEvent {
        seq,
        epoch: 1,
        session: Some("s1".to_string()),
        turn: Some(3),
        kind: FrontendEventKind::Sentence {
            text: format!("第{seq}句"),
        },
    }
}

fn push_range(ring: &EventRing, seqs: std::ops::RangeInclusive<u64>) {
    for seq in seqs {
        ring.push(&event(seq));
    }
}

#[test]
fn snapshot_projection_keeps_all_identity_fields() {
    let snapshot = FrontendSnapshot {
        last_seq: 9,
        epoch: 2,
        session: Some("会话".to_string()),
        turn: Some(4),
        voice_active: true,
    };
    let info = snapshot_info(&snapshot);
    assert_eq!(info.last_seq, 9);
    assert_eq!(info.epoch, 2);
    assert_eq!(info.session.as_deref(), Some("会话"));
    assert_eq!(info.turn, Some(4));
    assert!(info.voice_active);
}

#[test]
fn event_projection_carries_text_only_for_text_kinds() {
    let sentence = event_info(&event(1));
    assert_eq!(sentence.kind, "sentence");
    assert_eq!(sentence.text.as_deref(), Some("第1句"));
    let voice = FrontendEvent {
        seq: 2,
        epoch: 1,
        session: None,
        turn: None,
        kind: FrontendEventKind::VoiceEnded,
    };
    let info = event_info(&voice);
    assert_eq!(info.kind, "voice_ended");
    assert_eq!(info.text, None);
}

#[test]
fn ring_keeps_only_capacity_and_gap_is_reported() {
    let ring = EventRing::new();
    push_range(&ring, 1..=300);
    assert_eq!(ring.latest_seq(), 300);
    // 容量 256：最旧保留 45（300-256+1）。
    assert!(ring.covers(44), "after=44 时 45.. 仍连续");
    assert!(!ring.covers(43), "after=43 时 44 已被淘汰 → 缺口");
    assert!(!ring.covers(1000), "客户端声称宿主没发过的 seq 不覆盖");
    let replay = ring.replay_after(298);
    assert_eq!(
        replay.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![299, 300]
    );
    // 空环：只有 after=0 算覆盖（没有可补的历史）。
    let empty = EventRing::new();
    assert!(empty.covers(0));
    assert!(!empty.covers(1));
}

#[test]
fn overflow_marks_dropped_below_until_next_event() {
    let ring = EventRing::new();
    push_range(&ring, 1..=10);
    ring.mark_overflow(10);
    assert!(!ring.covers(9), "溢出缺口以内的续接必须 resync");
    assert!(ring.covers(10), "溢出点本身之后是连续的");
    ring.push(&event(11));
    assert!(ring.covers(10));
    assert!(!ring.covers(5));
}

#[test]
fn attach_drains_hub_into_ring_without_renumbering() {
    let hub = Arc::new(FrontendEventHub::new());
    let ring = EventRing::new();
    ring.attach(Arc::clone(&hub));
    hub.publish(
        FrontendEventKind::UserLine {
            text: "你好".to_string(),
        },
        1,
        Some("s1".to_string()),
        Some(1),
    );
    hub.publish(
        FrontendEventKind::VoiceStarted,
        1,
        Some("s1".to_string()),
        Some(1),
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while ring.latest_seq() < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        ring.latest_seq(),
        2,
        "环必须抄到 hub 的全局 seq（不重编号）"
    );
    let events = ring.replay_after(0);
    assert_eq!(events[0].seq, 1);
    assert_eq!(events[1].seq, 2);
    // 幂等：再 attach 同一个 hub 不应重复抄写或重置。
    ring.attach(Arc::clone(&hub));
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(ring.latest_seq(), 2);
}
