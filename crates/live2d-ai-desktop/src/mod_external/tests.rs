//! mod_external 的安装 / 外置进程 / 协议门测试（自 mod_external.rs 拆出，2026-11-29）。
//!
//! 拆分原因：S6 加入协议 2 双门（READY + hello）与失败清理用例后，父文件总行数
//! 越过 1000 行硬门禁。测试仍与生产实现同目录、共用同一套假包脚手架；父文件用
//! `#[path]` 挂回来（与 web_api 既有测试拆分同一先例）。
//!
//! 只跑 unix：这些用例用 `/bin/sh` 假包与 `kill` 验进程语义（Windows 真机
//! 由 M4 手工/打包流程覆盖）。

use super::protocol2::running_ids;
use super::*;
use crate::mods_scan::scan;
use crate::web_api::mod_runtime::RuntimeRegistry;
use std::os::unix::fs::PermissionsExt;

fn write_exec(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, body).unwrap();
    let mut perm = fs::metadata(path).unwrap().permissions();
    perm.set_mode(0o755);
    fs::set_permissions(path, perm).unwrap();
}

/// 测试内串行锁。
///
/// running_table 是**进程级全局**：同一模块的多个测试并行跑时，A 的
/// reconcile 会把 B 起的包当成「未勾选」停掉。串行化这组「真起进程」的
/// 用例，消除这个共享状态竞争的假失败（被测行为本身不是并发安全的——
/// 生产路径由 RECONCILE_LOCK 串行化）。
fn serial() -> std::sync::MutexGuard<'static, ()> {
    test_serial_guard()
}

/// 协议 2 启动门的宿主上下文（端口 0 = 未绑定，用来验证拒绝路径）。
fn test_host() -> Protocol2Host {
    Protocol2Host::new(RuntimeRegistry::new(), 0)
}

/// 写一份最小可安装包。目录名可与清单 id 不同（模拟 rc.2 支持的版本目录）。
fn write_package(
    root: &Path,
    dir_name: &str,
    id: &str,
    version: &str,
    extra: &[(&str, &str)],
) -> PathBuf {
    let dir = root.join(dir_name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
            dir.join("mod.toml"),
            format!(
                "schema = 2\nid = \"{id}\"\nname = \"{id}\"\nversion = \"{version}\"\napi_version = 1\nkind = \"process\"\nentry = \"run.sh\"\nprotocol = \"1\"\n"
            ),
        )
        .unwrap();
    write_exec(&dir.join("run.sh"), "#!/bin/sh\necho READY\nsleep 30\n");
    for (rel, body) in extra {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, body).unwrap();
    }
    dir
}

/// 目录树的「相对路径 → 文件内容」快照（测试包很小，整份读进内存对比足够）。
fn tree_snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                out.push((rel, fs::read(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}

/// `mods_root` 下遗留的安装暂存目录。
fn staging_leftovers(mods_root: &Path) -> Vec<String> {
    fs::read_dir(mods_root)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with(".install-"))
                .collect()
        })
        .unwrap_or_default()
}

/// 把文件写成 0o000；返回非 root 下它是否真的读不出来（root 用注入点兜底）。
fn unreadable_mode_file(path: &Path) -> bool {
    fs::write(path, "不可读").unwrap();
    let mut perm = fs::metadata(path).unwrap().permissions();
    perm.set_mode(0o000);
    fs::set_permissions(path, perm).unwrap();
    fs::read(path).is_err()
}

#[test]
fn schema1_still_loads_and_scan_does_not_run_entry() {
    let root = std::env::temp_dir().join(format!("l2d-schema1-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let dir = root.join("mods").join("plain-tool");
    let sentinel = root.join("sentinel");
    write_exec(
        &dir.join("run.sh"),
        &format!("#!/bin/sh\ntouch {}\n", sentinel.display()),
    );
    fs::write(
            dir.join("mod.toml"),
            "schema = 1\nid = \"plain-tool\"\nname = \"plain\"\nversion = \"1\"\napi_version = 1\nkind = \"process\"\nentry = \"run.sh\"\n",
        )
        .unwrap();
    let rows = scan(&root.join("mods"), &[]);
    let row = rows.iter().find(|row| row.id == "plain-tool").unwrap();
    assert!(row.selectable, "{:?}", row.reason);
    assert!(row.protocol.is_empty());
    assert!(!sentinel.exists(), "扫描执行了入口");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn missing_dependency_and_version_conflict_are_listed() {
    let root = std::env::temp_dir().join(format!("l2d-dep-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let mods = root.join("mods");
    for (id, version, depends) in [
        ("helper", "2", None),
        ("needs-missing", "1", Some("absent@1")),
        ("needs-helper", "1", Some("helper@1")),
    ] {
        let dir = mods.join(id);
        write_exec(&dir.join("run.sh"), "#!/bin/sh\necho READY\nsleep 30\n");
        let dep_line = match depends {
            Some(dep) => format!("depends = \"{dep}\"\n"),
            None => String::new(),
        };
        fs::write(
                dir.join("mod.toml"),
                format!(
                    "schema = 2\nid = \"{id}\"\nname = \"{id}\"\nversion = \"{version}\"\napi_version = 1\nkind = \"process\"\nentry = \"run.sh\"\nprotocol = \"1\"\n{dep_line}"
                ),
            )
            .unwrap();
    }
    let rows = scan(&mods, &[]);
    let missing = rows.iter().find(|row| row.id == "needs-missing").unwrap();
    assert!(!missing.selectable);
    let why = missing.reason.as_deref().unwrap();
    assert!(why.contains("缺少依赖"), "{why}");
    assert!(why.contains("needs-missing -> absent"), "{why}");
    let clash = rows.iter().find(|row| row.id == "needs-helper").unwrap();
    assert!(!clash.selectable);
    let why = clash.reason.as_deref().unwrap();
    assert!(why.contains("版本冲突"), "{why}");
    assert!(why.contains("需要 1"), "{why}");
    assert!(why.contains("已装 2"), "{why}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn install_handshake_stop_failure_and_uninstall() {
    let root = std::env::temp_dir().join(format!("l2d-life-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let pkg = root.join("pkg").join("sample-tool");
    write_exec(
        &pkg.join("run.sh"),
        "#!/bin/sh\nsleep 0.4\necho READY\nsleep 30\n",
    );
    fs::write(
            pkg.join("mod.toml"),
            "schema = 2\nid = \"sample-tool\"\nname = \"sample\"\nversion = \"1\"\napi_version = 1\nkind = \"process\"\nentry = \"run.sh\"\nprotocol = \"1\"\n",
        )
        .unwrap();
    let mods = root.join("mods");
    let installed = install_package(&mods, &pkg).unwrap();
    let rows = scan(&mods, &[]);
    let row = rows.iter().find(|row| row.id == "sample-tool").unwrap();
    assert!(row.selectable, "{:?}", row.reason);
    let program = row.program.clone().unwrap();
    let mut proc = ExternalProc::spawn(&program, &installed).unwrap();
    assert_eq!(proc.poll(), Handshake::Starting);
    assert_eq!(proc.wait_ready(Duration::from_secs(3)), Handshake::Ready);
    proc.stop();

    let bad = root.join("pkg").join("bad-tool");
    write_exec(
        &bad.join("run.sh"),
        "#!/bin/sh\necho FAIL 配置打不开\nexit 1\n",
    );
    fs::write(
            bad.join("mod.toml"),
            "schema = 2\nid = \"bad-tool\"\nname = \"bad\"\nversion = \"1\"\napi_version = 1\nkind = \"process\"\nentry = \"run.sh\"\nprotocol = \"1\"\n",
        )
        .unwrap();
    install_package(&mods, &bad).unwrap();
    let rows = scan(&mods, &[]);
    let bad_row = rows.iter().find(|row| row.id == "bad-tool").unwrap();
    let mut failed = ExternalProc::spawn(bad_row.program.as_ref().unwrap(), &bad_row.dir).unwrap();
    match failed.wait_ready(Duration::from_secs(2)) {
        Handshake::Failed(message) => assert!(message.contains("FAIL"), "{message}"),
        other => panic!("应看见失败，实际 {other:?}"),
    }
    uninstall_package(&mods, "sample-tool").unwrap();
    uninstall_package(&mods, "bad-tool").unwrap();
    let rows = scan(&mods, &[]);
    assert!(
        rows.iter()
            .all(|row| row.id != "sample-tool" && row.id != "bad-tool")
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn pet_release_swap_rollback_and_uninstall() {
    let root = std::env::temp_dir().join(format!("l2d-pet-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let mods = root.join("mods");
    for (bucket, version) in [("a", "1"), ("b", "2")] {
        let dir = root.join(bucket).join("desk-pet");
        write_exec(&dir.join("run.sh"), "#!/bin/sh\necho READY\nsleep 30\n");
        fs::write(
                dir.join("mod.toml"),
                format!(
                    "schema = 2\nid = \"desk-pet\"\nname = \"desk-pet\"\nversion = \"{version}\"\napi_version = 1\nkind = \"process\"\nentry = \"run.sh\"\nprotocol = \"1\"\n"
                ),
            )
            .unwrap();
    }
    install_package(&mods, &root.join("a").join("desk-pet")).unwrap();
    let version_of = |mods: &std::path::Path| {
        scan(mods, &[])
            .into_iter()
            .find(|row| row.id == "desk-pet")
            .map(|row| row.version)
    };
    assert_eq!(version_of(&mods).as_deref(), Some("1"));
    uninstall_package(&mods, "desk-pet").unwrap();
    install_package(&mods, &root.join("b").join("desk-pet")).unwrap();
    assert_eq!(version_of(&mods).as_deref(), Some("2"));
    uninstall_package(&mods, "desk-pet").unwrap();
    install_package(&mods, &root.join("a").join("desk-pet")).unwrap();
    assert_eq!(version_of(&mods).as_deref(), Some("1"));
    uninstall_package(&mods, "desk-pet").unwrap();
    assert!(version_of(&mods).is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn shipped_reconcile_waits_for_ready_then_stop_removes_it() {
    let _serial = serial();
    let root = std::env::temp_dir().join(format!("l2d-recon-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let dir = root.join("mods").join("sample-tool");
    write_exec(&dir.join("run.sh"), "#!/bin/sh\necho READY\nsleep 30\n");
    fs::write(
            dir.join("mod.toml"),
            "schema = 2\nid = \"sample-tool\"\nname = \"sample\"\nversion = \"1\"\napi_version = 1\nkind = \"process\"\nentry = \"run.sh\"\nprotocol = \"1\"\n",
        )
        .unwrap();
    let rows = scan(&root.join("mods"), &[]);
    let host = test_host();
    let (started, _, failed) = reconcile_protocol(&rows, &["sample-tool".to_string()], &host);
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(started, vec!["sample-tool".to_string()]);
    assert!(running_ids().iter().any(|id| id == "sample-tool"));
    let (started_again, stopped, failed) = reconcile_protocol(&rows, &[], &host);
    assert!(started_again.is_empty(), "{started_again:?}");
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(stopped, vec!["sample-tool".to_string()]);
    assert!(!running_ids().iter().any(|id| id == "sample-tool"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn missing_or_invalid_source_is_rejected_before_any_directory_exists() {
    let root = std::env::temp_dir().join(format!("l2d-missing-src-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let mods = root.join("mods");
    // 源目录不存在：Err，且连 mods/ 都不创建（rc.2 会在这里留下一只空目录）。
    let err = install_package(&mods, &root.join("packages").join("absent-tool")).unwrap_err();
    assert!(err.contains("源包"), "{err}");
    assert!(!mods.exists(), "验证失败不应创建 mods 目录");
    // 清单缺失 / id 非法：同样在创建暂存目录之前拒绝。
    let no_manifest = root.join("packages").join("no-manifest");
    fs::create_dir_all(&no_manifest).unwrap();
    assert!(
        install_package(&mods, &no_manifest)
            .unwrap_err()
            .contains("mod.toml")
    );
    let bad_id = write_package(&root, "packages/bad-id-1.0.0", "Bad_ID", "1", &[]);
    assert!(
        install_package(&mods, &bad_id)
            .unwrap_err()
            .contains("不合法")
    );
    assert!(!mods.exists(), "验证失败不应创建 mods 目录");
    assert!(staging_leftovers(&mods).is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn copy_failure_cleans_staging_and_valid_retry_succeeds() {
    let root = std::env::temp_dir().join(format!("l2d-copy-fail-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let mods = root.join("mods");
    // 邻居包：失败清理不得动其它已装好的目录。
    let neighbour = write_package(
        &root,
        "packages/neighbour-1.0.0",
        "neighbour-tool",
        "1",
        &[],
    );
    install_package(&mods, &neighbour).unwrap();
    let neighbour_before = tree_snapshot(&mods.join("neighbour-tool"));
    let good = write_package(
        &root,
        "packages/good-1.0.0",
        "stage-retry-tool",
        "1",
        &[("data/notes.txt", "hello")],
    );
    let bad = write_package(
        &root,
        "packages/bad-1.0.0",
        "stage-retry-tool",
        "1",
        &[("data/notes.txt", "hello")],
    );
    let permission_failure = unreadable_mode_file(&bad.join("data/secret.txt"));
    let err = if permission_failure {
        install_package(&mods, &bad).unwrap_err()
    } else {
        // root 下 0o000 仍可读：用 cfg(test) 注入点，走同一条清理路径。
        *TEST_FAIL_ID.lock().unwrap() = Some("stage-retry-tool".to_string());
        install_package(&mods, &bad).unwrap_err()
    };
    assert!(!err.is_empty(), "{err}");
    assert!(
        !mods.join("stage-retry-tool").exists(),
        "失败后不应有最终目录"
    );
    assert!(
        staging_leftovers(&mods).is_empty(),
        "失败后不应有暂存目录残留"
    );
    assert_eq!(
        tree_snapshot(&mods.join("neighbour-tool")),
        neighbour_before
    );
    // 失败后同一有效包重试成功；安装目录名 = 清单 id（版本目录名被丢掉）。
    let installed = install_package(&mods, &good).unwrap();
    assert_eq!(installed, mods.join("stage-retry-tool"));
    assert_eq!(tree_snapshot(&installed), tree_snapshot(&good));
    assert!(
        scan(&mods, &[])
            .iter()
            .any(|row| row.id == "stage-retry-tool" && row.selectable)
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn existing_package_is_not_overwritten_and_leaves_no_staging() {
    let root = std::env::temp_dir().join(format!("l2d-existing-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let mods = root.join("mods");
    let old = write_package(
        &root,
        "packages/old-1.0.0",
        "stage-retry-tool",
        "1",
        &[("data/keep.txt", "old")],
    );
    install_package(&mods, &old).unwrap();
    let before = tree_snapshot(&mods.join("stage-retry-tool"));
    let newer = write_package(
        &root,
        "packages/new-2.0.0",
        "stage-retry-tool",
        "2",
        &[("data/new.txt", "new")],
    );
    let err = install_package(&mods, &newer).unwrap_err();
    assert!(err.contains("已经安装"), "{err}");
    assert_eq!(tree_snapshot(&mods.join("stage-retry-tool")), before);
    assert!(staging_leftovers(&mods).is_empty());
    let _ = fs::remove_dir_all(&root);
}
