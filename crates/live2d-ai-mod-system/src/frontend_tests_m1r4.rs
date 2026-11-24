//! [`frontend`](super) 的宿主单调权威反例测试族（M1R4 / M1R4R）。
//!
//! 覆盖：只有 UserLine 能推进 turn（含 session=None → 全局桶）；全局桶里的
//! 命名事件隔离；缺 turn 异会话收口隔离；NewEpoch 不清身份；串台与缺 turn
//! 开嗓边界。

use std::sync::Arc;

use super::*;

fn user_line(text: &str) -> FrontendEventKind {
    FrontendEventKind::UserLine {
        text: text.to_string(),
    }
}

// ------------------------------------------------ M1R4：污染向量反例

/// 反例一：**NewEpoch 后、缺 turn 的旧 VoiceStarted**。NewEpoch 推进 epoch
/// 后快照仍持有旧 turn 绑定（投影的 identity 不清除——NewEpoch 之后被
/// 打断轮的 VoiceEnded 还要用它）。此时一条缺 turn 的 VoiceStarted 无法
/// 证明属于新轮——不得重开 Playing、不得改写身份。
#[test]
fn after_new_epoch_missing_turn_voice_started_stays_closed() {
    let hub = Arc::new(FrontendEventHub::new());
    // 旧代：s5 / turn 9 开嗓（身份由 UserLine 建立）。
    hub.publish(user_line("问"), 5, Some("s5".to_string()), Some(9));
    hub.publish(
        FrontendEventKind::VoiceStarted,
        5,
        Some("s5".to_string()),
        Some(9),
    );
    hub.publish(FrontendEventKind::NewEpoch, 6, None, None);
    let snap = hub.snapshot();
    assert!(!snap.voice_active);
    assert_eq!(snap.epoch, 6);
    assert_eq!(
        snap.turn,
        Some(9),
        "NewEpoch 后旧 turn 绑定仍在（挡旧事件）"
    );

    // 迟到的旧 VoiceStarted（epoch 5）：stale，无效。
    hub.publish(
        FrontendEventKind::VoiceStarted,
        5,
        Some("s5".to_string()),
        None,
    );
    assert!(!hub.snapshot().voice_active);

    // 同代（epoch 6）但缺 turn、换会话的 VoiceStarted：异会话 → 隔离；
    // 即使当作全局桶，缺 turn 也无法证明属于当前轮——不得开嗓、不得改 session。
    hub.publish(
        FrontendEventKind::VoiceStarted,
        6,
        Some("s6-rogue".to_string()),
        None,
    );
    let snap = hub.snapshot();
    assert!(!snap.voice_active, "缺 turn 的开嗓必须被拒绝");
    assert_eq!(
        snap.session.as_deref(),
        Some("s5"),
        "缺 turn 不得改写 session"
    );
    assert_eq!(snap.turn, Some(9));
    assert_eq!(snap.epoch, 6);
}

/// 反例二：**跨 session（同 epoch 同 turn 异会话）**——turn 在 epoch 内
/// 唯一，同 turn 异会话只可能是串台数据：对快照完全无效。
#[test]
fn cross_session_same_turn_event_is_foreign() {
    let hub = Arc::new(FrontendEventHub::new());
    hub.publish(user_line("问"), 5, Some("s5".to_string()), Some(9));
    hub.publish(
        FrontendEventKind::VoiceStarted,
        5,
        Some("s5".to_string()),
        Some(9),
    );
    assert!(hub.snapshot().voice_active);

    // 串台：同 epoch 同 turn，但会话是 sB。
    hub.publish(
        FrontendEventKind::VoiceEnded,
        5,
        Some("sB".to_string()),
        Some(9),
    );
    let snap = hub.snapshot();
    assert!(snap.voice_active, "串台收口不得作用于当前轮");
    assert_eq!(snap.session.as_deref(), Some("s5"));

    // 串台开嗓同样无效（不改变什么，但不得改写身份）。
    hub.publish(
        FrontendEventKind::VoiceStarted,
        5,
        Some("sB".to_string()),
        Some(9),
    );
    let snap = hub.snapshot();
    assert_eq!(snap.session.as_deref(), Some("s5"), "串台事件不得改写身份");

    // 对照：**新 turn 的 UserLine**（异会话）是合法换轮，照常生效。
    hub.publish(user_line("B 的新消息"), 5, Some("sB".to_string()), Some(10));
    let snap = hub.snapshot();
    assert_eq!(snap.session.as_deref(), Some("sB"));
    assert_eq!(snap.turn, Some(10));
}

/// 反例三：缺 turn 事件在 **turn 尚未绑定**时不受限（早期会话 / 全局事件
/// 照常开嗓）——unproven 只在「turn 已绑定且事件无法证明当前」时触发。
#[test]
fn missing_turn_open_is_allowed_only_before_turn_is_bound() {
    let hub = Arc::new(FrontendEventHub::new());
    // turn 尚未绑定：缺 turn 的 VoiceStarted 照常开嗓（无旧轮可挡）。
    hub.publish(
        FrontendEventKind::VoiceStarted,
        3,
        Some("s3".to_string()),
        None,
    );
    let snap = hub.snapshot();
    assert!(snap.voice_active);
    assert_eq!(snap.turn, None);
    assert_eq!(snap.session.as_deref(), Some("s3"));

    // UserLine 绑定新 turn 后，同样的缺 turn 事件不再有开嗓权（收口仍可以）。
    hub.publish(user_line("首轮"), 3, Some("s3".to_string()), Some(4));
    assert_eq!(hub.snapshot().turn, Some(4));
    hub.publish(FrontendEventKind::VoiceEnded, 3, None, None);
    assert!(!hub.snapshot().voice_active);

    hub.publish(
        FrontendEventKind::VoiceStarted,
        3,
        Some("s3".to_string()),
        None,
    );
    assert!(
        !hub.snapshot().voice_active,
        "turn 已绑定后缺 turn 不得开嗓"
    );
}

// ------------------------------------------------ M1R4R：新反例

/// **只有权威 UserLine 能推进 turn**：VoiceStarted / VoiceEnded / NewEpoch
/// 携带更高的 turn 一律隔离——不得重绑身份、不得开嗓、不得收口。
#[test]
fn non_user_line_future_turn_is_isolated() {
    let hub = Arc::new(FrontendEventHub::new());
    hub.publish(user_line("问"), 5, Some("sA".to_string()), Some(9));
    hub.publish(
        FrontendEventKind::VoiceStarted,
        5,
        Some("sA".to_string()),
        Some(9),
    );
    assert!(hub.snapshot().voice_active);

    // VoiceEnded 带 turn 10（未来轮）：已绑定 turn 9 且不是 UserLine → 隔离。
    hub.publish(
        FrontendEventKind::VoiceEnded,
        5,
        Some("sB".to_string()),
        Some(10),
    );
    let snap = hub.snapshot();
    assert!(snap.voice_active, "非 UserLine 的未来 turn 不得收口");
    assert_eq!(snap.session.as_deref(), Some("sA"));
    assert_eq!(snap.turn, Some(9));

    // VoiceStarted 带 turn 10：不得开嗓（已 true，先收口再验）。
    hub.publish(FrontendEventKind::VoiceEnded, 5, None, None);
    assert!(!hub.snapshot().voice_active);
    hub.publish(
        FrontendEventKind::VoiceStarted,
        5,
        Some("sB".to_string()),
        Some(10),
    );
    let snap = hub.snapshot();
    assert!(!snap.voice_active, "非 UserLine 的未来 turn 不得开嗓");
    assert_eq!(snap.session.as_deref(), Some("sA"));
    assert_eq!(snap.turn, Some(9));

    // NewEpoch 带 turn 10：epoch 前进可以，但身份不重绑。
    hub.publish(
        FrontendEventKind::NewEpoch,
        6,
        Some("sB".to_string()),
        Some(10),
    );
    let snap = hub.snapshot();
    assert_eq!(snap.epoch, 5, "非 UserLine 的未来 turn 连换代也不可信");
    assert_eq!(snap.session.as_deref(), Some("sA"), "身份不得重绑");
    assert_eq!(snap.turn, Some(9));

    // 对照：正常的 NewEpoch(None,None) 推进 epoch、收口，但不清身份。
    hub.publish(FrontendEventKind::NewEpoch, 6, None, None);
    let snap = hub.snapshot();
    assert_eq!(snap.epoch, 6);
    assert_eq!(snap.session.as_deref(), Some("sA"));
    assert_eq!(snap.turn, Some(9));
}

/// **全局桶里的命名事件**：A→全局新 turn 重绑后，命名事件是串台——既不能
/// 开嗓也不能收口（公开 `session=None` 无法区分 Unbound/Global，靠内部三态）。
#[test]
fn named_events_inside_global_turn_are_isolated() {
    let hub = Arc::new(FrontendEventHub::new());
    hub.publish(user_line("A"), 5, Some("sA".to_string()), Some(1));
    // A → 全局新 turn。
    hub.publish(user_line("全局轮"), 5, None, Some(2));
    assert_eq!(hub.snapshot().session, None);

    // 全局桶里的命名开嗓：隔离。
    hub.publish(
        FrontendEventKind::VoiceStarted,
        5,
        Some("sB".to_string()),
        Some(2),
    );
    assert!(!hub.snapshot().voice_active, "全局轮里的命名开嗓必须隔离");

    // 合法的全局同轮开嗓（UserLine 之后、同 turn、session=None）→ 允许。
    hub.publish(FrontendEventKind::VoiceStarted, 5, None, Some(2));
    assert!(hub.snapshot().voice_active, "全局桶同轮开嗓应生效");

    // 全局桶里的命名收口：隔离（不得关掉全局桶的播放）。
    hub.publish(
        FrontendEventKind::VoiceEnded,
        5,
        Some("sB".to_string()),
        Some(2),
    );
    assert!(hub.snapshot().voice_active, "全局轮里的命名收口必须隔离");
    assert_eq!(hub.snapshot().session, None, "身份不得被命名事件改写");

    // 合法的全局收口。
    hub.publish(FrontendEventKind::VoiceEnded, 5, None, Some(2));
    assert!(!hub.snapshot().voice_active);
}

/// **权威新 turn 的 session=None 整体重绑到全局桶**（A→全局新 turn）。
#[test]
fn authoritative_new_turn_without_session_rebinds_to_global_bucket() {
    let hub = Arc::new(FrontendEventHub::new());
    hub.publish(user_line("A 的第一句"), 5, Some("sA".to_string()), Some(1));
    hub.publish(
        FrontendEventKind::VoiceStarted,
        5,
        Some("sA".to_string()),
        Some(1),
    );
    assert!(hub.snapshot().voice_active);

    hub.publish(user_line("全局轮"), 5, None, Some(2));
    let snap = hub.snapshot();
    assert_eq!(snap.session, None, "新 turn 的全局桶必须清除命名会话绑定");
    assert_eq!(snap.turn, Some(2));
    assert_eq!(snap.epoch, 5);

    // 普通同轮匿名事件：保持全局桶绑定。
    hub.publish(
        FrontendEventKind::Sentence {
            text: "句".to_string(),
        },
        5,
        None,
        None,
    );
    let snap = hub.snapshot();
    assert_eq!(snap.session, None);
    assert_eq!(snap.turn, Some(2));
}

/// **缺 turn + 显式异会话的 VoiceEnded 必须隔离**（会话隔离优先）。
#[test]
fn foreign_missing_turn_voice_ended_is_isolated() {
    let hub = Arc::new(FrontendEventHub::new());
    hub.publish(user_line("问"), 5, Some("sA".to_string()), Some(9));
    hub.publish(
        FrontendEventKind::VoiceStarted,
        5,
        Some("sA".to_string()),
        Some(9),
    );
    assert!(hub.snapshot().voice_active);

    hub.publish(
        FrontendEventKind::VoiceEnded,
        5,
        Some("sB".to_string()),
        None,
    );
    let snap = hub.snapshot();
    assert!(snap.voice_active, "异会话 VoiceEnded 不得收口当前会话");
    assert_eq!(snap.session.as_deref(), Some("sA"));
    assert_eq!(snap.turn, Some(9));

    // 对照：全局桶（session=None）的缺 turn VoiceEnded 属 unproven → 可收口。
    hub.publish(FrontendEventKind::VoiceEnded, 5, None, None);
    assert!(!hub.snapshot().voice_active);
    assert_eq!(hub.snapshot().session.as_deref(), Some("sA"));
}

/// **NewEpoch(None, None) 不得清旧身份**（与 D reducer 对齐）。
#[test]
fn new_epoch_without_identity_keeps_known_bindings() {
    let hub = Arc::new(FrontendEventHub::new());
    hub.publish(user_line("问"), 5, Some("sA".to_string()), Some(9));
    hub.publish(
        FrontendEventKind::VoiceStarted,
        5,
        Some("sA".to_string()),
        Some(9),
    );
    hub.publish(FrontendEventKind::NewEpoch, 6, None, None);
    let snap = hub.snapshot();
    assert_eq!(snap.epoch, 6);
    assert!(!snap.voice_active);
    assert_eq!(
        snap.session.as_deref(),
        Some("sA"),
        "NewEpoch 不得清会话绑定"
    );
    assert_eq!(snap.turn, Some(9), "NewEpoch 不得清 turn 绑定");
}

/// **高 epoch + 非未来 turn 的非 UserLine 事件**不得改写快照。
///
/// 例：当前 (E5, sA, t9) 正在播放，来一条 VoiceStarted(E6, sB, t1)——旧实现
/// 只挡「更高 turn」，这条会借高 epoch 把身份换成 (6,sB,1) 并开嗓。
/// 非 UserLine 只能作用于**当前权威身份**；turn 不同一律隔离。
#[test]
fn non_user_line_high_epoch_with_old_turn_is_isolated() {
    let hub = Arc::new(FrontendEventHub::new());
    hub.publish(user_line("问"), 5, Some("sA".to_string()), Some(9));
    hub.publish(
        FrontendEventKind::VoiceStarted,
        5,
        Some("sA".to_string()),
        Some(9),
    );
    assert!(hub.snapshot().voice_active);

    hub.publish(
        FrontendEventKind::VoiceEnded,
        5,
        Some("sA".to_string()),
        Some(9),
    );
    assert!(!hub.snapshot().voice_active);

    // 高 epoch、旧 turn、异会话：隔离（不得换代/换会话/回退 turn/开嗓）。
    hub.publish(
        FrontendEventKind::VoiceStarted,
        6,
        Some("sB".to_string()),
        Some(1),
    );
    let snap = hub.snapshot();
    assert!(!snap.voice_active, "不得开嗓");
    assert_eq!(snap.epoch, 5, "不得换代");
    assert_eq!(snap.session.as_deref(), Some("sA"), "不得换会话");
    assert_eq!(snap.turn, Some(9), "不得回退 turn");

    // 对照：UserLine 在更高 epoch 推进新轮 —— 合法整体重绑。
    hub.publish(user_line("B"), 6, Some("sB".to_string()), Some(10));
    let snap = hub.snapshot();
    assert_eq!(snap.epoch, 6);
    assert_eq!(snap.session.as_deref(), Some("sB"));
    assert_eq!(snap.turn, Some(10));
}
