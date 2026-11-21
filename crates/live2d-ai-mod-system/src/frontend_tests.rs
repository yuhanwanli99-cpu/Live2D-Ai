//! [`frontend`](super) 模块的单测（拆分文件保持源码 ≤500 行门禁口径）。

use std::sync::Arc;

use super::*;

fn user_line(text: &str) -> FrontendEventKind {
    FrontendEventKind::UserLine {
        text: text.to_string(),
    }
}

#[test]
fn disabled_capability_refuses_subscription() {
    let cap = FrontendEvents::disabled();
    assert!(!cap.enabled());
    assert!(cap.subscribe(8).is_none());
}

#[test]
fn events_arrive_in_publish_order_with_seq() {
    let hub = Arc::new(FrontendEventHub::new());
    let cap = FrontendEvents::new(Arc::clone(&hub));
    let rx = cap.subscribe(8).expect("capability enabled");

    hub.publish(user_line("你好"), 1, Some("s-a".to_string()));
    hub.publish(FrontendEventKind::VoiceStarted, 1, None);
    hub.publish(FrontendEventKind::VoiceEnded, 1, None);

    let e1 = rx.try_recv().expect("first");
    let FrontendEventItem::Event(e1) = e1 else {
        panic!("应为事件")
    };
    assert_eq!(e1.seq, 1);
    assert_eq!(e1.epoch, 1);
    assert_eq!(e1.session.as_deref(), Some("s-a"));
    assert_eq!(e1.kind, user_line("你好"));

    let FrontendEventItem::Event(e2) = rx.try_recv().expect("second") else {
        panic!("应为事件")
    };
    assert_eq!(e2.seq, 2);
    assert_eq!(e2.kind, FrontendEventKind::VoiceStarted);
    let FrontendEventItem::Event(e3) = rx.try_recv().expect("third") else {
        panic!("应为事件")
    };
    assert_eq!(e3.seq, 3);
    assert_eq!(e3.kind, FrontendEventKind::VoiceEnded);
    assert!(rx.try_recv().is_none(), "通道应已取空");
}

#[test]
fn snapshot_tracks_voice_and_epoch_authoritatively() {
    let hub = Arc::new(FrontendEventHub::new());
    assert_eq!(hub.snapshot(), FrontendSnapshot::default());

    hub.publish(FrontendEventKind::VoiceStarted, 5, None);
    let snap = hub.snapshot();
    assert!(snap.voice_active);
    assert_eq!(snap.epoch, 5);
    assert_eq!(snap.last_seq, 1);

    hub.publish(FrontendEventKind::NewEpoch, 6, None);
    let snap = hub.snapshot();
    // NewEpoch = 收口事实：即使消费者没取到这条事件，快照也说「不再发声」。
    assert!(!snap.voice_active);
    assert_eq!(snap.epoch, 6);
    assert_eq!(snap.last_seq, 2);
}

/// 溢出契约：丢最旧、给 Overflow 告知、快照可 resync——
/// `VoiceEnded` 被挤掉也**不会**让快照停在 Playing。
#[test]
fn overflow_reports_loss_and_snapshot_resyncs() {
    let hub = Arc::new(FrontendEventHub::new());
    let rx = hub.subscribe(2);

    // 容量 2：第 3 条发布时第 1 条（VoiceStarted）被挤掉。
    hub.publish(FrontendEventKind::VoiceStarted, 9, None); // seq 1, 丢失
    hub.publish(
        FrontendEventKind::Sentence {
            text: "句".to_string(),
        },
        9,
        None,
    ); // seq 2
    hub.publish(FrontendEventKind::VoiceEnded, 9, None); // seq 3

    let first = rx.try_recv().expect("先结算溢出");
    assert_eq!(first, FrontendEventItem::Overflow { lost: 1 });

    // 剩下两条旧事件按序出队（消费者已被提醒它们可能不完整）。
    let FrontendEventItem::Event(e2) = rx.try_recv().expect("seq2") else {
        panic!("应为事件")
    };
    assert_eq!(e2.seq, 2);
    let FrontendEventItem::Event(e3) = rx.try_recv().expect("seq3") else {
        panic!("应为事件")
    };
    assert_eq!(e3.kind, FrontendEventKind::VoiceEnded);

    // 权威 resync：VoiceStarted 确实丢了，但快照说 voice_active=false。
    assert!(!rx.snapshot().voice_active);
}

/// 连续溢出但消费者一直不来：快照仍能恢复终态（永久 Playing 的反例）。
#[test]
fn long_overflow_still_leaves_a_resyncable_snapshot() {
    let hub = Arc::new(FrontendEventHub::new());
    let rx = hub.subscribe(2);
    for i in 0..50u64 {
        hub.publish(FrontendEventKind::VoiceStarted, i, None);
        hub.publish(FrontendEventKind::VoiceEnded, i, None);
    }
    // 消费者中途丢下通道不管，之后一次性来收：
    loop {
        match rx.try_recv() {
            Some(FrontendEventItem::Overflow { .. }) => continue,
            Some(FrontendEventItem::Event(_)) => continue,
            None => break,
        }
    }
    assert!(!rx.snapshot().voice_active, "溢出后快照必须已收口");
}

#[test]
fn no_subscriber_publish_is_cheap_and_snapshot_still_updates() {
    let hub = Arc::new(FrontendEventHub::new());
    hub.publish(user_line("无消费者"), 3, None);
    assert_eq!(hub.subscriber_count(), 0);
    assert_eq!(hub.snapshot().last_seq, 1);
    // 事后订阅者从「现在」开始收（不补播历史）。
    let rx = hub.subscribe(4);
    assert!(rx.try_recv().is_none());
}

#[test]
fn closed_subscription_stops_accumulating() {
    let hub = Arc::new(FrontendEventHub::new());
    let rx = hub.subscribe(4);
    hub.publish(user_line("开窗期"), 1, None);
    rx.close();

    // 关窗后的事件不进它的队列（「无打开窗口时不积累 UI 队列」）。
    hub.publish(user_line("关窗后"), 2, None);
    // 已缓冲的事件也被放弃（close 即收口）。
    assert!(rx.try_recv().is_none(), "close 后通道应恒空");

    // 但关闭前的未取事件仍在？——不：close 清空并停收，这是刻意语义。
    // hub 快照不受订阅者关闭影响（它服务所有消费者与未来订阅者）。
    assert_eq!(hub.snapshot().last_seq, 2);
    // 惰性回收发生在下次 publish：关闭的订阅者当场出列。
    hub.publish(user_line("再一条"), 3, None);
    assert_eq!(hub.subscriber_count(), 0, "publish 时惰性回收已关闭订阅者");
}

#[test]
fn capacity_zero_is_clamped_to_one() {
    let hub = Arc::new(FrontendEventHub::new());
    let rx = hub.subscribe(0);
    hub.publish(user_line("a"), 1, None);
    hub.publish(user_line("b"), 1, None);
    assert_eq!(rx.try_recv(), Some(FrontendEventItem::Overflow { lost: 1 }));
    let FrontendEventItem::Event(e) = rx.try_recv().expect("仅存的一条") else {
        panic!("应为事件")
    };
    assert_eq!(e.kind, user_line("b"));
}

#[test]
fn receiver_survives_independent_of_capability_handle() {
    // 接收端持 Arc clone：能力句柄丢掉后订阅照常工作（UI 控制器存接收端）。
    let hub = Arc::new(FrontendEventHub::new());
    let rx = {
        let cap = FrontendEvents::new(Arc::clone(&hub));
        cap.subscribe(4).expect("enabled")
        // cap 在此 drop
    };
    hub.publish(FrontendEventKind::VoiceStarted, 2, None);
    let FrontendEventItem::Event(e) = rx.try_recv().expect("仍能收到") else {
        panic!("应为事件")
    };
    assert_eq!(e.kind, FrontendEventKind::VoiceStarted);
}
