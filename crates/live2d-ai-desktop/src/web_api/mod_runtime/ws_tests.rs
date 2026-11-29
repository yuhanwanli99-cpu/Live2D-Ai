//! 事件流状态机单测：续接（after）不重复、缺口/换代 resync、30Hz playback、
//! heartbeat、shutdown 帧。
//!
//! 不建立真实 socket：直接驱动 StreamSession（与写线程同一套 frame 逻辑），
//! socket 层只做 serde 序列化 + send。

use std::time::{Duration, Instant};

use live2d_ai_mod_protocol::{FrontendSnapshotInfo, frame_type};
use live2d_ai_mod_system::{FrontendEvent, FrontendEventKind, ModPlayback, PlaybackReading};

use super::*;
use crate::web_api::mod_runtime::RuntimeRegistry;

fn event(seq: u64) -> FrontendEvent {
    FrontendEvent {
        seq,
        epoch: 1,
        session: Some("s1".to_string()),
        turn: Some(2),
        kind: FrontendEventKind::Sentence {
            text: format!("句{seq}"),
        },
    }
}

fn snapshot(last_seq: u64, epoch: u64) -> FrontendSnapshotInfo {
    FrontendSnapshotInfo {
        last_seq,
        epoch,
        session: Some("s1".to_string()),
        turn: Some(2),
        voice_active: false,
    }
}

/// 建一个带实例的运行时（拿 shutdown latch 与事件环）。
fn runtime_parts() -> (
    std::sync::Arc<RuntimeRegistry>,
    std::sync::Arc<super::super::registry::ShutdownLatch>,
    std::sync::Arc<super::super::events::EventRing>,
) {
    let runtime = RuntimeRegistry::new();
    let lease = runtime.begin_spawn("desk-pet", live2d_ai_mod_protocol::PROTOCOL_V2);
    let access = runtime.stream_access(&lease.token).expect("活跃实例");
    (std::sync::Arc::clone(&runtime), access.shutdown, runtime.event_ring())
}

#[test]
fn query_parser_reads_after_epoch_and_token() {
    assert_eq!(
        parse_events_query("/api/v1/mod-runtime/events?after=42&epoch=3").unwrap(),
        EventsQuery {
            after: 42,
            epoch: 3
        }
    );
    assert_eq!(
        parse_events_query("/api/v1/mod-runtime/events").unwrap(),
        EventsQuery::default()
    );
    assert!(parse_events_query("/api/v1/mod-runtime/events?after=-1").is_err());
    assert_eq!(
        query_token("/api/v1/mod-runtime/events?token=abc&after=1").as_deref(),
        Some("abc")
    );
    assert_eq!(query_token("/api/v1/mod-runtime/events?after=1"), None);
}

#[test]
fn after_zero_sends_snapshot_then_live_only() {
    let (_runtime, shutdown, ring) = runtime_parts();
    let now = Instant::now();
    let mut session = StreamSession::new(
        ring.clone(),
        snapshot(0, 1),
        0,
        0,
        shutdown,
        None,
        now,
    );
    let frames = session.initial_frames();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].frame_type, frame_type::SNAPSHOT);
    assert_eq!(frames[0].data["last_seq"], 0);
    // 快照之后发布的事件按增量来（不会被当作 replay 重复）。
    ring.push(&event(1));
    let tick = session.tick(now + Duration::from_millis(33));
    let events: Vec<&StreamFrame> = tick
        .iter()
        .filter(|frame| frame.frame_type == frame_type::EVENT)
        .collect();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data["seq"], 1);
}

#[test]
fn after_n_replays_ring_without_duplicates() {
    let (_runtime, shutdown, ring) = runtime_parts();
    for seq in 1..=8 {
        ring.push(&event(seq));
    }
    let now = Instant::now();
    let mut session = StreamSession::new(
        ring.clone(),
        snapshot(8, 1),
        3,
        1,
        shutdown,
        None,
        now,
    );
    let frames = session.initial_frames();
    assert_eq!(frames[0].frame_type, frame_type::SNAPSHOT);
    let replayed: Vec<u64> = frames
        .iter()
        .filter(|frame| frame.frame_type == frame_type::EVENT)
        .map(|frame| frame.data["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(replayed, vec![4, 5, 6, 7, 8], "只补 seq>after，且不重复");
    // 再 tick：不得重复发 ≤ cursor 事件。
    let tick = session.tick(now + Duration::from_millis(33));
    assert!(
        tick.iter().all(|frame| frame.frame_type != frame_type::EVENT),
        "续接后 tick 不得重发旧事件：{tick:?}"
    );
    // 新事件照常来。
    ring.push(&event(9));
    let tick = session.tick(now + Duration::from_millis(66));
    let seqs: Vec<u64> = tick
        .iter()
        .filter(|frame| frame.frame_type == frame_type::EVENT)
        .map(|frame| frame.data["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs, vec![9]);
}

#[test]
fn gap_in_ring_requests_resync_instead_of_partial_replay() {
    let (_runtime, shutdown, ring) = runtime_parts();
    // 环里只有 5..=8；客户端 after=2（3、4 已不可补）。
    for seq in 5..=8 {
        ring.push(&event(seq));
    }
    let now = Instant::now();
    let mut session = StreamSession::new(
        ring.clone(),
        snapshot(8, 1),
        2,
        1,
        shutdown,
        None,
        now,
    );
    let frames = session.initial_frames();
    assert_eq!(frames[0].frame_type, frame_type::SNAPSHOT);
    assert_eq!(frames[1].frame_type, frame_type::RESYNC);
    assert!(
        frames.iter().all(|frame| frame.frame_type != frame_type::EVENT),
        "缺口时不得补发半截事件"
    );
}

#[test]
fn epoch_mismatch_and_ahead_after_request_resync() {
    let (_runtime, shutdown, ring) = runtime_parts();
    for seq in 1..=3 {
        ring.push(&event(seq));
    }
    let now = Instant::now();
    let mut epoch_session = StreamSession::new(
        ring.clone(),
        snapshot(3, 2),
        2,
        1, // 客户端旧 epoch
        shutdown,
        None,
        now,
    );
    let frames = epoch_session.initial_frames();
    assert!(frames.iter().any(|frame| frame.frame_type == frame_type::RESYNC));

    let (_runtime2, shutdown2, ring2) = runtime_parts();
    for seq in 1..=3 {
        ring2.push(&event(seq));
    }
    let mut ahead = StreamSession::new(
        ring2,
        snapshot(3, 1),
        99, // 宿主没发过的事件序号
        1,
        shutdown2,
        None,
        now,
    );
    let frames = ahead.initial_frames();
    assert!(frames.iter().any(|frame| frame.frame_type == frame_type::RESYNC));
}

#[test]
fn playback_is_30hz_with_100ms_keepalive() {
    let (_runtime, shutdown, ring) = runtime_parts();
    let playback = ModPlayback::new(|| PlaybackReading {
        playback_active: true,
        mouth_level: Some(0.5),
    });
    let now = Instant::now();
    let mut session = StreamSession::new(
        ring,
        snapshot(0, 1),
        0,
        0,
        shutdown,
        Some(playback),
        now,
    );
    assert!(session.initial_frames().len() == 1);
    // 第一个 tick：值从 None → Some，必发。
    let first = session.tick(now + Duration::from_millis(33));
    assert_eq!(
        first
            .iter()
            .filter(|frame| frame.frame_type == frame_type::PLAYBACK)
            .count(),
        1
    );
    // 33ms 后值没变 → 不发（不刷无意义帧）。
    let second = session.tick(now + Duration::from_millis(66));
    assert_eq!(
        second
            .iter()
            .filter(|frame| frame.frame_type == frame_type::PLAYBACK)
            .count(),
        0
    );
    // 100ms 保活：即使没变也发一帧。
    let third = session.tick(now + Duration::from_millis(150));
    assert_eq!(
        third
            .iter()
            .filter(|frame| frame.frame_type == frame_type::PLAYBACK)
            .count(),
        1
    );
}

#[test]
fn heartbeat_carries_current_cursor_every_5s() {
    let (_runtime, shutdown, ring) = runtime_parts();
    let now = Instant::now();
    let mut session = StreamSession::new(ring, snapshot(0, 1), 0, 0, shutdown, None, now);
    session.initial_frames();
    assert!(
        session
            .tick(now + Duration::from_millis(33))
            .iter()
            .all(|frame| frame.frame_type != frame_type::HEARTBEAT)
    );
    let heartbeat = session.tick(now + Duration::from_secs(6));
    let frame = heartbeat
        .iter()
        .find(|frame| frame.frame_type == frame_type::HEARTBEAT)
        .expect("5s 后必须有 heartbeat");
    assert_eq!(frame.data["seq"], 0);
}

#[test]
fn shutdown_latch_emits_shutdown_frame_and_finishes() {
    let (_runtime, shutdown, ring) = runtime_parts();
    let now = Instant::now();
    let mut session = StreamSession::new(
        ring,
        snapshot(0, 1),
        0,
        0,
        std::sync::Arc::clone(&shutdown),
        None,
        now,
    );
    assert!(!session.finished());
    shutdown.request("host_stop");
    let frames = session.tick(now + Duration::from_millis(33));
    let frame = frames
        .iter()
        .find(|frame| frame.frame_type == frame_type::SHUTDOWN)
        .expect("停止前必须发 shutdown 帧");
    assert_eq!(frame.data["reason"], "host_stop");
    assert!(session.finished(), "发完 shutdown 帧会话结束");
}
