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

    hub.publish(user_line("你好"), 1, Some("s-a".to_string()), Some(3));
    hub.publish(FrontendEventKind::VoiceStarted, 1, None, Some(3));
    hub.publish(FrontendEventKind::VoiceEnded, 1, None, Some(3));

    let e1 = rx.try_recv().expect("first");
    let FrontendEventItem::Event(e1) = e1 else {
        panic!("应为事件")
    };
    assert_eq!(e1.seq, 1);
    assert_eq!(e1.epoch, 1);
    assert_eq!(e1.session.as_deref(), Some("s-a"));
    assert_eq!(e1.turn, Some(3));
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
fn snapshot_tracks_voice_epoch_and_identity() {
    let hub = Arc::new(FrontendEventHub::new());
    assert_eq!(hub.snapshot(), FrontendSnapshot::default());

    // 身份只由权威 UserLine 建立（M1R4R）。
    hub.publish(
        FrontendEventKind::UserLine {
            text: "你好".to_string(),
        },
        5,
        Some("s-b".to_string()),
        Some(9),
    );
    hub.publish(
        FrontendEventKind::VoiceStarted,
        5,
        Some("s-b".to_string()),
        Some(9),
    );
    let snap = hub.snapshot();
    assert!(snap.voice_active);
    assert_eq!(snap.epoch, 5);
    assert_eq!(snap.session.as_deref(), Some("s-b"));
    assert_eq!(snap.turn, Some(9));
    assert_eq!(snap.last_seq, 2);

    // NewEpoch = 收口事实：即使消费者没取到这条事件，快照也说「不再发声」；
    // 身份（session/turn）不因 NewEpoch(None,None) 被清除。
    hub.publish(FrontendEventKind::NewEpoch, 6, None, None);
    let snap = hub.snapshot();
    assert!(!snap.voice_active);
    assert_eq!(snap.epoch, 6);
    assert_eq!(snap.session.as_deref(), Some("s-b"));
    assert_eq!(snap.turn, Some(9));
    assert_eq!(snap.last_seq, 3);
}

/// 溢出契约：丢最旧、给 Overflow 告知、快照可 resync——
/// `VoiceEnded` 被挤掉也**不会**让快照停在 Playing。
#[test]
fn overflow_reports_loss_and_snapshot_resyncs() {
    let hub = Arc::new(FrontendEventHub::new());
    let rx = hub.subscribe(2);

    // 先用 UserLine 建立权威身份，再制造溢出。
    hub.publish(
        FrontendEventKind::UserLine {
            text: "问".to_string(),
        },
        9,
        None,
        Some(1),
    );
    // 容量 2：后续 4 条里最旧两条会被挤掉。
    hub.publish(FrontendEventKind::VoiceStarted, 9, None, Some(1)); // seq 2, 丢失
    hub.publish(
        FrontendEventKind::Sentence {
            text: "句".to_string(),
        },
        9,
        None,
        Some(1),
    ); // seq 2
    hub.publish(FrontendEventKind::VoiceEnded, 9, None, Some(1)); // seq 3

    let first = rx.try_recv().expect("先结算溢出");
    assert_eq!(first, FrontendEventItem::Overflow { lost: 2 });

    // 剩下两条旧事件按序出队（消费者已被提醒它们可能不完整）：
    // 丢的是 seq1（UserLine）与 seq2（VoiceStarted）。
    let FrontendEventItem::Event(e3) = rx.try_recv().expect("seq3") else {
        panic!("应为事件")
    };
    assert_eq!(e3.seq, 3);
    let FrontendEventItem::Event(e4) = rx.try_recv().expect("seq4") else {
        panic!("应为事件")
    };
    assert_eq!(e4.kind, FrontendEventKind::VoiceEnded);

    // 权威 resync：VoiceStarted 确实丢了，但快照说 voice_active=false，
    // 且身份（本轮 turn）仍可恢复。
    let snap = rx.snapshot();
    assert!(!snap.voice_active);
    assert_eq!(snap.turn, Some(1));
}

/// 连续溢出但消费者一直不来：快照仍能恢复终态（永久 Playing 的反例）。
#[test]
fn long_overflow_still_leaves_a_resyncable_snapshot() {
    let hub = Arc::new(FrontendEventHub::new());
    let rx = hub.subscribe(2);
    // 先由 UserLine 建立真实 Playing（否则 VoiceStarted 不算开嗓，测试是伪阳性）。
    hub.publish(
        FrontendEventKind::UserLine {
            text: "问".to_string(),
        },
        0,
        None,
        Some(0),
    );
    hub.publish(FrontendEventKind::VoiceStarted, 0, None, Some(0));
    {
        // 消费到 Playing，确认前置成立。
        while let Some(item) = rx.try_recv() {
            if let FrontendEventItem::Event(ev) = item
                && ev.kind == FrontendEventKind::VoiceStarted
            {
                break;
            }
        }
    }
    assert!(rx.snapshot().voice_active, "前置：真实进入 Playing");
    for i in 1..50u64 {
        // 真实序列：每轮由 UserLine 推进 turn，再有 VoiceStarted/Ended。
        hub.publish(
            FrontendEventKind::UserLine {
                text: format!("第 {i} 轮"),
            },
            i,
            None,
            Some(i),
        );
        hub.publish(FrontendEventKind::VoiceStarted, i, None, Some(i));
        hub.publish(FrontendEventKind::VoiceEnded, i, None, Some(i));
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
    hub.publish(user_line("无消费者"), 3, None, None);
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
    hub.publish(user_line("开窗期"), 1, None, None);
    rx.close();

    // 关窗后的事件不进它的队列（「无打开窗口时不积累 UI 队列」）。
    hub.publish(user_line("关窗后"), 2, None, None);
    // 已缓冲的事件也被放弃（close 即收口）。
    assert!(rx.try_recv().is_none(), "close 后通道应恒空");

    // hub 快照不受订阅者关闭影响（它服务所有消费者与未来订阅者）。
    assert_eq!(hub.snapshot().last_seq, 2);
    // 关闭当场出列：下一次 publish 前就不再被计入。
    assert_eq!(hub.subscriber_count(), 0, "close 后订阅者应立刻出列");
    hub.publish(user_line("再一条"), 3, None, None);
    assert_eq!(hub.subscriber_count(), 0);
}

/// M1R：Drop = 自动退订——不依赖下一次 publish 的惰性回收。
#[test]
fn dropped_receiver_unsubscribes_without_a_follow_up_publish() {
    let hub = Arc::new(FrontendEventHub::new());
    {
        let _rx = hub.subscribe(4);
        assert_eq!(hub.subscriber_count(), 1);
    } // drop 在这里发生
    assert_eq!(
        hub.subscriber_count(),
        0,
        "Drop 后订阅者表必须立刻少一个死条目"
    );
}

#[test]
fn capacity_zero_is_clamped_to_one() {
    let hub = Arc::new(FrontendEventHub::new());
    let rx = hub.subscribe(0);
    hub.publish(user_line("a"), 1, None, None);
    hub.publish(user_line("b"), 1, None, None);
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
    hub.publish(FrontendEventKind::VoiceStarted, 2, None, None);
    let FrontendEventItem::Event(e) = rx.try_recv().expect("仍能收到") else {
        panic!("应为事件")
    };
    assert_eq!(e.kind, FrontendEventKind::VoiceStarted);
}

/// M1R：seq 分配与快照更新在同一临界区——并发发布时快照 last_seq
/// 单调不回退、全部 seq 恰好是 1..=N（锁外分配会让两者交错）。
#[test]
fn concurrent_publishes_keep_seq_total_and_snapshot_monotonic() {
    let hub = Arc::new(FrontendEventHub::new());
    let rx = hub.subscribe(8192);
    const THREADS: u64 = 4;
    const PER_THREAD: u64 = 2000;

    // 采样线程：持续读快照，last_seq 绝不允许回退。
    let sampler_hub = Arc::clone(&hub);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sampler = {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            let mut last = 0u64;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let s = sampler_hub.snapshot();
                assert!(
                    s.last_seq >= last,
                    "快照 last_seq 回退：{last} -> {}",
                    s.last_seq
                );
                last = s.last_seq;
            }
        })
    };

    let mut handles = Vec::new();
    for t in 0..THREADS {
        let hub = Arc::clone(&hub);
        handles.push(std::thread::spawn(move || {
            for i in 0..PER_THREAD {
                hub.publish(
                    FrontendEventKind::Sentence {
                        text: format!("t{t}-{i}"),
                    },
                    1,
                    None,
                    None,
                );
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    sampler.join().unwrap();

    // 全部事件入队（容量足够）：seq 集合恰好 1..=N，无重复无空洞。
    let mut seqs = Vec::new();
    while let Some(item) = rx.try_recv() {
        if let FrontendEventItem::Event(e) = item {
            seqs.push(e.seq);
        }
    }
    let total = THREADS * PER_THREAD;
    assert_eq!(seqs.len() as u64, total, "一条不丢（容量足够）");
    seqs.sort_unstable();
    for (idx, seq) in seqs.into_iter().enumerate() {
        assert_eq!(seq, idx as u64 + 1, "seq 必须是 1..=N 的全序");
    }
    assert_eq!(hub.snapshot().last_seq, total);
}

// ------------------------------------------------ M1R3：宿主侧快照单调权威

/// 旧 epoch 的事件对快照**完全无效**——不改身份、不置 Playing：
/// 迟到的旧 VoiceStarted 不能让新代重新进入播放态。
#[test]
fn stale_epoch_event_never_reopens_playing_or_rewrites_identity() {
    let hub = Arc::new(FrontendEventHub::new());
    // 当前代：epoch 5、s5、turn 9，正在播放（身份由 UserLine 建立）。
    hub.publish(
        FrontendEventKind::UserLine {
            text: "问".to_string(),
        },
        5,
        Some("s5".to_string()),
        Some(9),
    );
    hub.publish(
        FrontendEventKind::VoiceStarted,
        5,
        Some("s5".to_string()),
        Some(9),
    );
    assert!(hub.snapshot().voice_active);

    // 迟到的旧代 VoiceStarted（epoch 3）：不得改写身份（此刻本来就 true，
    // 重点是收口之后旧事件再也翻不回去）。
    hub.publish(
        FrontendEventKind::VoiceStarted,
        3,
        Some("s3".to_string()),
        Some(7),
    );
    let snap = hub.snapshot();
    assert_eq!(snap.epoch, 5, "旧 epoch 不得改写身份");
    assert_eq!(snap.session.as_deref(), Some("s5"));
    assert_eq!(snap.turn, Some(9));

    // 当前代收口。
    hub.publish(
        FrontendEventKind::VoiceEnded,
        5,
        Some("s5".to_string()),
        Some(9),
    );
    assert!(!hub.snapshot().voice_active);

    // 收口后迟到的旧 VoiceStarted 不得让快照回到 Playing。
    hub.publish(
        FrontendEventKind::VoiceStarted,
        3,
        Some("s3".to_string()),
        Some(7),
    );
    let snap = hub.snapshot();
    assert!(!snap.voice_active, "旧 VoiceStarted 不得重新置 Playing");
    assert_eq!(snap.epoch, 5);
    assert_eq!(snap.session.as_deref(), Some("s5"));
    assert_eq!(snap.turn, Some(9));
}

/// 同 epoch 的**旧 turn** 事件同样无效（含收口事件——权威只由当前轮推进）。
#[test]
fn stale_turn_event_is_ignored_by_snapshot() {
    let hub = Arc::new(FrontendEventHub::new());
    hub.publish(
        FrontendEventKind::UserLine {
            text: "问".to_string(),
        },
        2,
        Some("s2".to_string()),
        Some(8),
    );
    hub.publish(
        FrontendEventKind::VoiceStarted,
        2,
        Some("s2".to_string()),
        Some(8),
    );
    // 旧 turn（7）的 VoiceEnded：不得收口当前轮、不得回退身份。
    hub.publish(
        FrontendEventKind::VoiceEnded,
        2,
        Some("s1".to_string()),
        Some(7),
    );
    let snap = hub.snapshot();
    assert!(snap.voice_active, "旧轮收口不得作用于当前轮");
    assert_eq!(snap.turn, Some(8));
    assert_eq!(snap.session.as_deref(), Some("s2"));
    // 旧 turn 的 VoiceStarted 同理（不改变什么，但也不得回退）。
    hub.publish(
        FrontendEventKind::VoiceStarted,
        2,
        Some("s1".to_string()),
        Some(6),
    );
    assert!(hub.snapshot().voice_active);
    assert_eq!(hub.snapshot().turn, Some(8));
    assert_eq!(hub.snapshot().session.as_deref(), Some("s2"));
}

/// `session=None`（全局桶）与 `turn=None`（主链未携带）都**不得清除**快照
/// 已知的身份绑定。
///
/// M1R4：**缺 turn 事件在 turn 已绑定后不再开嗓**（无法证明属于当前轮），
/// 也不得改写 session——最后一段断言从 M1R3 的「生效」翻转为「无效」。
#[test]
fn anonymous_event_keeps_known_identity() {
    let hub = Arc::new(FrontendEventHub::new());
    hub.publish(
        FrontendEventKind::UserLine {
            text: "绑定".to_string(),
        },
        1,
        Some("s1".to_string()),
        Some(3),
    );
    let snap = hub.snapshot();
    assert_eq!(snap.session.as_deref(), Some("s1"));
    assert_eq!(snap.turn, Some(3));

    // 全局桶事件（session=None、turn=Some 且等于当前轮）：生效但不清
    // session——turn 可证当前，允许开嗓。
    hub.publish(FrontendEventKind::VoiceStarted, 1, None, Some(3));
    let snap = hub.snapshot();
    assert!(snap.voice_active);
    assert_eq!(
        snap.session.as_deref(),
        Some("s1"),
        "全局桶不得清除 session"
    );

    // 无 turn 事件：收口事实仍采纳（宁可错收口），但不清 turn。
    hub.publish(
        FrontendEventKind::VoiceEnded,
        1,
        Some("s1".to_string()),
        None,
    );
    let snap = hub.snapshot();
    assert!(!snap.voice_active);
    assert_eq!(snap.turn, Some(3), "turn 缺失不得清除已知 turn");

    // 完全匿名（None/None）：**缺 turn 且 turn 已绑定**——无法证明属于
    // 当前轮（M1R4）：不得开嗓、不得改写身份。
    hub.publish(FrontendEventKind::VoiceStarted, 1, None, None);
    let snap = hub.snapshot();
    assert!(
        !snap.voice_active,
        "缺 turn 无法证明当前轮：不得开嗓（M1R4）"
    );
    assert_eq!(snap.session.as_deref(), Some("s1"));
    assert_eq!(snap.turn, Some(3));
}
