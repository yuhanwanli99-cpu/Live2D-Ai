//! 实例注册表单测：令牌 / 401-403 分界 / 握手门 / 状态 JSON。
//!
//! 不 spawn 真实进程、不连网络：直接驱动注册表状态机，覆盖启动门与状态端点
//! 依赖的全部语义。

use std::sync::Arc;
use std::time::Duration;

use live2d_ai_mod_protocol::WindowInfo;

use super::*;

fn lease(runtime: &Arc<RuntimeRegistry>, id: &str) -> SpawnLease {
    runtime.begin_spawn(id, live2d_ai_mod_protocol::PROTOCOL_V2)
}

fn debug_window() -> WindowInfo {
    WindowInfo {
        opened: true,
        title: Some("桌宠".to_string()),
        width: Some(320),
        height: Some(480),
        coverage: Some(0.5),
    }
}

#[test]
fn token_is_32_hex_and_instance_is_monotonic() {
    let runtime = RuntimeRegistry::new();
    let first = lease(&runtime, "desk-pet");
    assert_eq!(first.token.len(), 32);
    assert!(
        first.token.chars().all(|c| c.is_ascii_hexdigit()),
        "{}",
        first.token
    );
    assert_eq!(first.instance, 1);
    // 同一 id 再 spawn：旧令牌立即作废（退休），instance +1。
    let second = lease(&runtime, "desk-pet");
    assert_eq!(second.instance, 2);
    assert_ne!(second.token, first.token);
    assert!(matches!(
        runtime.resolve(Some(&first.token)),
        Resolve::Stale
    ));
    assert!(matches!(
        runtime.resolve(Some(&second.token)),
        Resolve::Active { .. }
    ));
    // 未知 / 缺令牌 = 401 那一档。
    assert!(matches!(runtime.resolve(None), Resolve::Unauthorized));
    assert!(matches!(
        runtime.resolve(Some("deadbeef")),
        Resolve::Unauthorized
    ));
}

#[test]
fn hello_gate_waits_for_mark_ready_without_holding_lock() {
    let runtime = RuntimeRegistry::new();
    let lease = lease(&runtime, "desk-pet");
    // 另一个线程等 hello；主线程 mark_ready 必须能拿到锁并唤醒它。
    let wait_runtime = Arc::clone(&runtime);
    let token = lease.token.clone();
    let waiter =
        std::thread::spawn(move || wait_runtime.wait_hello(&token, Duration::from_secs(2)));
    std::thread::sleep(Duration::from_millis(30));
    runtime.mark_ready(&lease.token, Some(debug_window()));
    assert_eq!(waiter.join().unwrap(), Ok(()));
}

#[test]
fn hello_gate_times_out_and_returns_error_state() {
    let runtime = RuntimeRegistry::new();
    let lease = lease(&runtime, "desk-pet");
    let err = runtime
        .wait_hello(&lease.token, Duration::from_millis(30))
        .unwrap_err();
    assert!(err.contains("超时"), "{err}");
    // 进程退出 → 等待方拿到具体原因。
    let wait_runtime = Arc::clone(&runtime);
    let token = lease.token.clone();
    let waiter =
        std::thread::spawn(move || wait_runtime.wait_hello(&token, Duration::from_secs(2)));
    std::thread::sleep(Duration::from_millis(20));
    runtime.process_exited(&lease.token);
    let err = waiter.join().unwrap().unwrap_err();
    assert!(err.contains("process_exited"), "{err}");
}

#[test]
fn function_ready_requires_hello_and_records_window() {
    let runtime = RuntimeRegistry::new();
    let lease = lease(&runtime, "desk-pet");
    assert!(
        !runtime.mark_function_ready(&lease.token, debug_window()),
        "hello 之前 ready 必须被拒（HTTP 层映射 409）"
    );
    runtime.mark_ready(&lease.token, None);
    assert!(runtime.mark_function_ready(&lease.token, debug_window()));
    let status = runtime.status_json();
    let row = &status["mods"][0];
    assert_eq!(row["handshake"], "ready");
    assert_eq!(row["function_ready"], true);
    assert_eq!(row["window"]["width"], 320);
    assert_eq!(row["protocol"], "2");
    assert_eq!(row["closed"], false);
}

#[test]
fn function_start_requires_ready_and_preserves_reported_failure() {
    let runtime = RuntimeRegistry::new();
    let lease = lease(&runtime, "engine");
    runtime.mark_ready(&lease.token, None);
    assert!(
        runtime
            .wait_function_ready(&lease.token, Duration::ZERO, || true)
            .is_err()
    );
    assert!(runtime.mark_function_ready(&lease.token, WindowInfo::default()));
    assert_eq!(
        runtime.wait_function_ready(&lease.token, Duration::ZERO, || true),
        Ok(())
    );

    let failed = runtime.begin_spawn("engine", live2d_ai_mod_protocol::PROTOCOL_V2);
    runtime.mark_ready(&failed.token, None);
    runtime.record_error(&failed.token, "dependency_unavailable", "引擎未安装", false);
    assert_eq!(
        runtime.wait_function_ready(&failed.token, Duration::ZERO, || false),
        Err("dependency_unavailable: 引擎未安装".to_string())
    );
}

#[test]
fn hello_is_idempotent_and_keeps_function_ready() {
    let runtime = RuntimeRegistry::new();
    let lease = lease(&runtime, "desk-pet");
    runtime.mark_ready(&lease.token, None);
    assert!(runtime.mark_function_ready(&lease.token, debug_window()));
    runtime.mark_ready(&lease.token, None);
    let row = &runtime.status_json()["mods"][0];
    assert_eq!(row["handshake"], "ready");
    assert_eq!(row["function_ready"], true, "重复 hello 不得重置功能就绪");
}

#[test]
fn error_and_close_are_visible_in_status() {
    let runtime = RuntimeRegistry::new();
    let lease = lease(&runtime, "desk-pet");
    assert!(runtime.record_error(
        &lease.token,
        live2d_ai_mod_protocol::error_code::WINDOW_FAILED,
        "创建窗口失败",
        false
    ));
    let row = &runtime.status_json()["mods"][0];
    assert_eq!(row["last_error"], "window_failed: 创建窗口失败");
    assert!(runtime.mark_closed(&lease.token, "window_closed"));
    let row = &runtime.status_json()["mods"][0];
    assert_eq!(row["closed"], true);
}

#[test]
fn status_log_tail_keeps_last_20_lines() {
    let runtime = RuntimeRegistry::new();
    let lease = lease(&runtime, "desk-pet");
    let lines = Arc::new(Mutex::new(
        (1..=25)
            .map(|n| format!("line-{n}"))
            .collect::<Vec<String>>(),
    ));
    runtime.mark_spawned(&lease.token, 4321, Arc::clone(&lines));
    let row = &runtime.status_json()["mods"][0];
    assert_eq!(row["pid"], 4321);
    let tail: Vec<String> = row["log_tail"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_string())
        .collect();
    assert_eq!(tail.len(), 20);
    assert_eq!(tail[0], "line-6");
    assert_eq!(tail[19], "line-25");
}

#[test]
fn shutdown_latch_wakes_streams_and_waits_for_connections() {
    let runtime = RuntimeRegistry::new();
    let lease = lease(&runtime, "desk-pet");
    let access = runtime.stream_access(&lease.token).expect("活跃实例");
    let guard = access.register();
    assert!(runtime.request_shutdown(&lease.token, "host_stop"));
    // reason 置位后连接应尽快退出；这里模拟「连接读到 shutdown 后关闭」。
    assert!(!runtime.wait_streams_closed(&lease.token, Duration::from_millis(30)));
    drop(guard);
    assert!(runtime.wait_streams_closed(&lease.token, Duration::from_secs(2)));
    runtime.finish_shutdown(&lease.token);
    assert!(matches!(
        runtime.resolve(Some(&lease.token)),
        Resolve::Stale
    ));
    assert!(runtime.status_json()["mods"].as_array().unwrap().is_empty());
}

#[test]
fn spawn_with_zero_pid_is_visible_as_spawned() {
    let runtime = RuntimeRegistry::new();
    let _lease = lease(&runtime, "desk-pet");
    let row = &runtime.status_json()["mods"][0];
    assert_eq!(row["handshake"], "spawned");
    assert_eq!(row["pid"], 0);
    assert_eq!(row["log_tail"].as_array().unwrap().len(), 0);
}

#[test]
fn dead_process_is_reported_as_exited_instead_of_ready() {
    let runtime = RuntimeRegistry::new();
    let lease = lease(&runtime, "desk-pet");
    runtime.mark_ready(&lease.token, None);
    assert!(runtime.mark_function_ready(&lease.token, debug_window()));
    // 进程还活着：状态不动。
    runtime.mark_exited_if_dead(|_| Some(true));
    assert_eq!(runtime.status_json()["mods"][0]["handshake"], "ready");
    // 进程死了但没上报 close（崩溃 / 被外部杀）：状态必须变成 exited 并带原因。
    runtime.mark_exited_if_dead(|_| Some(false));
    let row = &runtime.status_json()["mods"][0];
    assert_eq!(row["handshake"], "exited");
    assert_eq!(
        row["function_ready"], true,
        "历史就绪事实保留（不是假的 ready）"
    );
    assert!(
        row["last_error"]
            .as_str()
            .unwrap_or("")
            .contains("进程已退出"),
        "{row}"
    );
}

#[test]
fn closed_instance_is_not_flagged_as_crashed() {
    let runtime = RuntimeRegistry::new();
    let lease = lease(&runtime, "desk-pet");
    runtime.mark_ready(&lease.token, None);
    assert!(runtime.mark_closed(&lease.token, "window_closed"));
    runtime.mark_exited_if_dead(|_| Some(false));
    let row = &runtime.status_json()["mods"][0];
    assert_eq!(row["handshake"], "ready", "正常关窗不是崩溃");
    assert_eq!(row["closed"], true);
}
