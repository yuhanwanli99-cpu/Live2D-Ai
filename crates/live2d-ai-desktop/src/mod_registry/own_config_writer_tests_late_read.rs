//! [`own_config_writer`](super) 的**跨提交迟读**测试族（M1R4 拆分文件：
//! 主测试文件回到 ≤500 行棘轮内；M1R4R 改用追加式 `ledger()` API）。
//!
//! 覆盖：逐笔终态账本（`ModOwnConfig::ledger` → `OwnConfigLedger::outcome`）
//! 的跨提交迟读判定、保留窗边界、以及「在飞」断言的确定性（M1R4R：用
//! registry 锁挡住 writer，消除合法调度竞态）。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use live2d_ai_mod_system::OwnConfigOutcome;

use super::tests::{registry_with_test_mod, tempfile_dir, wait_confirmed};
use super::*;
use crate::mod_registry::tests_support::FACTORIES;

/// 轮询等某笔落定（`ledger().outcome(seq)` 不再是 InFlight）。
fn wait_settled(cap: &live2d_ai_mod_system::ModOwnConfig, seq: u64) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while matches!(
        cap.ledger().map(|l| l.outcome(seq)),
        Some(OwnConfigOutcome::InFlight)
    ) {
        assert!(
            std::time::Instant::now() < deadline,
            "未在限期内落定 #{seq}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

// ------------------------------------------------ M1R4R：跨提交迟读判定

/// M1R4R：**跨提交迟读可判定**。「#1 失败 → #2 成功」终态里
/// `confirmed_version=2 / pending=0 / last_error=None`——仅凭这三个字段
/// 无法回答「seq 1 成功了吗」（这正是审查指出的歧义）。账本按 seq 查：
/// - 在 `recent` 内找到 seq → 该行即终态；
/// - `pending==1 && seq==settled_upto+1` → 在飞；其余未落定号 → 不可追溯。
#[test]
fn cross_submission_late_read_is_decidable() {
    let dir = tempfile_dir();
    let ro = dir.path().join("ro");
    std::fs::create_dir_all(&ro).unwrap();
    let manifest_path = ro.join("mods.json");
    let registry = Arc::new(Mutex::new(
        ModRegistry::new(FACTORIES, &serde_json::json!({})).with_manifest_path(&manifest_path),
    ));
    let writer = OwnConfigWriter::spawn();
    writer.attach(Arc::clone(&registry));

    let cap = writer.for_mod("test");
    let perms = std::fs::metadata(&ro).unwrap().permissions();
    let mut ro_perms = perms.clone();
    ro_perms.set_readonly(true);
    std::fs::set_permissions(&ro, ro_perms).unwrap();

    // #1 失败（只读目录 → 原子写盘失败）。
    let seq1 = cap.submit(serde_json::json!({"doomed": true})).unwrap();
    assert_eq!(seq1, 1);
    wait_settled(&cap, seq1);
    assert!(matches!(
        cap.ledger().map(|l| l.outcome(seq1)),
        Some(OwnConfigOutcome::Failed(_))
    ));

    // 解除只读 → #2 成功（单在飞：#1 已落定，#2 被受理）。
    std::fs::set_permissions(&ro, perms).unwrap();
    let seq2 = cap.submit(serde_json::json!({"b": 2})).unwrap();
    assert_eq!(seq2, 2);
    wait_confirmed(&writer, "test", 2);

    let st = cap.status();
    // 旧歧义现场：三个常规字段与「#1 成功 #2 成功」的终态完全一致。
    assert_eq!(st.confirmed_version, 2);
    assert_eq!(st.pending, 0);
    assert_eq!(st.last_error, None);
    // 判定路径：按 seq 查账本。
    let ledger = cap.ledger().expect("宿主已注入账本");
    assert_eq!(ledger.settled_upto, 2);
    assert_eq!(ledger.recent.len(), 2, "#1 与 #2 都在窗内");
    assert!(
        matches!(ledger.outcome(seq1), OwnConfigOutcome::Failed(_)),
        "#1 的终态是失败（原因可见）：{:?}",
        ledger.outcome(seq1)
    );
    assert_eq!(ledger.outcome(seq2), OwnConfigOutcome::Succeeded);

    // 在飞分档：**先占住 registry 锁**再提交 #3——writer 会阻塞在
    // `registry.lock()`，保证读账本时 #3 一定还没落定（M1R4R：消除
    // 「提交后立刻断言 pending==1」的合法调度竞态）。
    let guard = registry.lock().unwrap();
    let seq3 = cap.submit(serde_json::json!({"c": 3})).unwrap();
    assert_eq!(seq3, 3);
    let ledger = cap.ledger().expect("账本");
    assert_eq!(ledger.pending, 1);
    assert_eq!(ledger.settled_upto, 2, "#3 尚未落定");
    assert_eq!(ledger.outcome(seq3), OwnConfigOutcome::InFlight);
    assert!(
        ledger.recent.iter().all(|s| s.seq != seq3),
        "在飞提交不得出现在终态窗里"
    );
    // 放开锁 → #3 落定（收尾，避免 writer 线程悬在测试末尾）。
    drop(guard);
    wait_confirmed(&writer, "test", 3);
    assert_eq!(
        cap.ledger().map(|l| l.outcome(3)),
        Some(OwnConfigOutcome::Succeeded)
    );
}

/// M1R4R：**迟读过窗**可判定（不是静默歧义）。窗只留最近 16 笔——第 17 笔
/// 落定后 seq 1 出窗：账本查不到，但 `outcome(1) == Untraceable`（已落定
/// 且出窗）——消费方回读当前配置自校，不得猜成功或失败。
#[test]
fn settlement_retention_window_bounds_late_reads() {
    let registry = registry_with_test_mod(serde_json::json!({}));
    let writer = OwnConfigWriter::spawn();
    writer.attach(Arc::clone(&registry));
    let cap = writer.for_mod("test");

    // 17 笔连续成功（内存 registry：persist 为 no-op、必成功）。
    for i in 1..=17u64 {
        assert_eq!(cap.submit(serde_json::json!({"n": i})), Some(i));
        wait_confirmed(&writer, "test", i);
    }
    let ledger = cap.ledger().expect("账本");
    assert_eq!(ledger.settled_upto, 17);
    assert_eq!(ledger.recent.len(), 16, "保留窗上限 16");
    // 窗内最旧是 seq 2；seq 1 已出窗。
    assert_eq!(ledger.recent.first().map(|s| s.seq), Some(2));
    assert!(ledger.recent.iter().all(|s| s.seq != 1), "seq 1 已出保留窗");
    assert_eq!(
        ledger.outcome(1),
        OwnConfigOutcome::Untraceable,
        "出窗只能报不可追溯，不得猜成功/失败"
    );
    // 窗内笔照常可查。
    assert_eq!(ledger.outcome(17), OwnConfigOutcome::Succeeded);
    // pending=0 时未来号（从未受理）不得虚报在飞 → 不可追溯。
    assert_eq!(ledger.outcome(18), OwnConfigOutcome::Untraceable);
}
