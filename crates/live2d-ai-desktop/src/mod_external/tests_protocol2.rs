//! 协议 2 启动门 / 环境变量 / 双门失败测试（自 mod_external/tests.rs 拆出，2026-11-29）。
//!
//! 与 `tests.rs` 分开的原因：前者已 500+ 行；协议 2 这组用例（含真子进程的
//! hello 超时 → kill / 清理）单独一份更便于按 S6 追。共享同一套 \/bin/sh 假包
//! 脚手架（这里复制最小的 write_exec，避免测试模块互相依赖）。
//!
//! 只跑 unix（`kill -0` / `/bin/sh` 依赖 POSIX；Windows 真机由 M4 覆盖）。

use super::protocol2::{launch_env, running_ids};
use super::*;
use crate::mods_scan::scan;
use crate::web_api::mod_runtime::RuntimeRegistry;
use std::os::unix::fs::PermissionsExt;

/// 与 tests.rs 同一把跨模块运行表串行锁。
fn serial() -> std::sync::MutexGuard<'static, ()> {
    test_serial_guard()
}

/// 写可执行假包入口。
fn write_exec(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, body).unwrap();
    let mut perm = fs::metadata(path).unwrap().permissions();
    perm.set_mode(0o755);
    fs::set_permissions(path, perm).unwrap();
}

/// 等文件出现（子进程启动是异步的；最多 2s）。
fn wait_file(path: &Path) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    false
}

#[test]
fn protocol2_hello_timeout_kills_and_cleans_instance() {
    let _serial = serial();
    let root = std::env::temp_dir().join(format!("l2d-p2-hello-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let dir = root.join("mods").join("slow-hello");
    write_exec(
        &dir.join("run.sh"),
        "#!/bin/sh\necho $$ > pid\necho READY\nsleep 30\n",
    );
    fs::write(
            dir.join("mod.toml"),
            "schema = 2\nid = \"slow-hello\"\nname = \"slow\"\nversion = \"1\"\napi_version = 1\nkind = \"process\"\nentry = \"run.sh\"\nprotocol = \"2\"\n",
        )
        .unwrap();
    let rows = scan(&root.join("mods"), &[]);
    let row = rows.iter().find(|row| row.id == "slow-hello").unwrap();
    assert!(row.selectable, "{:?}", row.reason);
    let runtime = RuntimeRegistry::new();
    // 端口 1：没有宿主在听，子进程的 hello 必然发送失败（它也不会重试成功）。
    // 门限压到 250ms：失败路径与生产同一条代码，只是不必拖慢整个测试套；
    // 生产 5s 由 protocol2_default_gates_are_five_seconds 守住。
    let mut host = Protocol2Host::new(std::sync::Arc::clone(&runtime), 1);
    host.hello_timeout = std::time::Duration::from_millis(250);
    let (started, stopped, failed) = reconcile_protocol(&rows, &["slow-hello".to_string()], &host);
    assert!(started.is_empty(), "{started:?}");
    assert!(stopped.is_empty(), "{stopped:?}");
    assert_eq!(failed.len(), 1, "{failed:?}");
    let (id, reason) = &failed[0];
    assert_eq!(id, "slow-hello");
    assert!(reason.contains("handshake_timeout"), "{reason}");
    assert!(reason.contains("hello"), "{reason}");
    // 实例清理干净（状态端点没有残影；令牌已退休）。
    assert!(runtime.status_json()["mods"].as_array().unwrap().is_empty());
    // 进程已被杀掉：pid 文件里的进程不在了（最多等 1s 收尸）。
    let pid_file = dir.join("pid");
    assert!(wait_file(&pid_file), "子进程应已写出 pid");
    let pid: i32 = {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if let Ok(pid) = fs::read_to_string(&pid_file)
                .unwrap_or_default()
                .trim()
                .parse::<i32>()
            {
                break pid;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "pid 文件 2s 内没有写出可解析的 pid"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut gone = false;
    while std::time::Instant::now() < deadline {
        let alive = std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !alive {
            gone = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(gone, "hello 门失败后必须 kill 子进程（pid={pid} 仍存活）");
    let _ = fs::remove_dir_all(&root);
}

/// 生产装配的两个门限必须是协议 §3 的 5s（失败路径测试用短门限，此处守默认）。
#[test]
fn protocol2_default_gates_are_five_seconds() {
    let host = Protocol2Host::new(RuntimeRegistry::new(), 18080);
    assert_eq!(host.ready_timeout, std::time::Duration::from_secs(5));
    assert_eq!(host.hello_timeout, std::time::Duration::from_secs(5));
}

/// 协议 2 启动上下文：六个环境变量名与取值逐字对应（不 spawn 进程）。
#[test]
fn launch_env_maps_all_six_context_variables() {
    use live2d_ai_mod_protocol::{LaunchContext, PROTOCOL_V2, env};
    let context = LaunchContext {
        host_url: "http://127.0.0.1:18080".to_string(),
        token: "0123456789abcdef0123456789abcdef".to_string(),
        mod_id: "desk-pet".to_string(),
        mod_version: "1.2.3".to_string(),
        protocol: PROTOCOL_V2.to_string(),
        instance: 7,
    };
    let envs = launch_env(&context);
    let get = |key: &str| envs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    assert_eq!(envs.len(), 6, "{envs:?}");
    assert_eq!(get(env::HOST_URL), Some("http://127.0.0.1:18080"));
    assert_eq!(get(env::TOKEN), Some(context.token.as_str()));
    assert_eq!(get(env::MOD_ID), Some("desk-pet"));
    assert_eq!(get(env::MOD_VERSION), Some("1.2.3"));
    assert_eq!(get(env::PROTOCOL), Some("2"));
    assert_eq!(get(env::INSTANCE), Some("7"));
}

/// 清单协议串不在支持范围：spawn **之前**拒绝，failed 原因 = incompatible_message。
///
/// 这条守的是「协议不兼容独立复验」（DESIGN 验收要点 3）：失败必须出现在
/// failed[].reason 里且可读，而不是冒出一个看不懂的进程启动错误。
#[test]
fn unsupported_protocol_is_rejected_before_spawn() {
    let _serial = serial();
    let root = std::env::temp_dir().join(format!("l2d-proto3-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let dir = root.join("mods").join("future-tool");
    write_exec(&dir.join("run.sh"), "#!/bin/sh\necho SHOULD_NOT_RUN\n");
    fs::write(
            dir.join("mod.toml"),
            "schema = 2\nid = \"future-tool\"\nname = \"future\"\nversion = \"1\"\napi_version = 1\nkind = \"process\"\nentry = \"run.sh\"\nprotocol = \"3\"\n",
        )
        .unwrap();
    let rows = scan(&root.join("mods"), &[]);
    let row = rows.iter().find(|row| row.id == "future-tool").unwrap();
    assert!(row.selectable, "{:?}", row.reason);
    let host = Protocol2Host::new(RuntimeRegistry::new(), 18080);
    let (started, stopped, failed) = reconcile_protocol(&rows, &["future-tool".to_string()], &host);
    assert!(started.is_empty(), "协议 3 不得进入 started：{started:?}");
    assert!(stopped.is_empty(), "{stopped:?}");
    assert_eq!(failed.len(), 1, "{failed:?}");
    let (id, reason) = &failed[0];
    assert_eq!(id, "future-tool");
    assert!(reason.contains("协议不兼容"), "{reason}");
    assert!(reason.contains("\"3\""), "{reason}");
    assert!(!running_ids().iter().any(|id| id == "future-tool"));
    let _ = fs::remove_dir_all(&root);
}
