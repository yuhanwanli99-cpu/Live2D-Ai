//! schema 2 外置进程包的依赖门、安装和就绪握手。
//!
//! 扫描仍只读清单。进程创建成功只表示「启动中」；stdout 出现单独一行
//! `READY` 之后才是就绪。`FAIL ...` 或进程退出都是可见失败。

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::mods_scan::DiscoveredMod;

/// 按已扫描的行把缺依赖和版本不符标成不可选。不启动任何程序。
pub fn apply_dependency_gates(rows: &mut [DiscoveredMod]) {
    let snapshot: Vec<(String, String, bool, Option<String>)> = rows
        .iter()
        .map(|row| {
            (
                row.id.clone(),
                row.version.clone(),
                row.selectable,
                row.reason.clone(),
            )
        })
        .collect();
    for row in rows.iter_mut() {
        if !row.selectable || row.depends.is_empty() {
            continue;
        }
        for dep in &row.depends {
            let (id, want) = split_dep(dep);
            match snapshot.iter().find(|(seen, ..)| seen == id) {
                None => {
                    row.selectable = false;
                    row.reason = Some(format!("缺少依赖 {dep}（依赖链：{} -> {id}）", row.id));
                    break;
                }
                Some((_, have, selectable, reason)) => {
                    if let Some(want) = want {
                        if have != want {
                            row.selectable = false;
                            row.reason = Some(format!(
                                "版本冲突 {id} 需要 {want}，已装 {have}（依赖链：{} -> {id}）",
                                row.id
                            ));
                            break;
                        }
                    }
                    if !selectable {
                        let why = reason.as_deref().unwrap_or("未知");
                        row.selectable = false;
                        row.reason = Some(format!(
                            "依赖 {id} 不可用：{why}（依赖链：{} -> {id}）",
                            row.id
                        ));
                        break;
                    }
                }
            }
        }
    }
}

fn split_dep(dep: &str) -> (&str, Option<&str>) {
    match dep.split_once('@') {
        Some((id, version)) => (id, Some(version)),
        None => (dep, None),
    }
}

/// 把一份包目录复制到 `mods_root/<目录名>`。目录名就是 id。
pub fn install_package(mods_root: &Path, package: &Path) -> Result<PathBuf, String> {
    // 2026-11-28（验收修复）：安装目录名优先取清单里的 `id`。
    // 发布物常带版本目录名（desk-pet-1.0.0），而扫描要求目录名 == 清单 id；
    // 按目录名装会把包装成不可用行。清单读不出来时再回退目录名。
    let dir_name = package
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "包目录没有名字".to_string())?;
    let manifest_id = std::fs::read_to_string(package.join("mod.toml"))
        .ok()
        .and_then(|text| crate::mods_scan_toml::parse(&text).ok())
        .and_then(|doc| {
            doc.top
                .get("id")
                .and_then(|value| value.as_str())
                .map(str::to_string)
        });
    let id = manifest_id.as_deref().unwrap_or(dir_name);
    if !crate::mods_scan::valid_id(id) {
        return Err(format!("包目录 `{id}` 不是合法 id"));
    }
    let dest = mods_root.join(id);
    if dest.exists() {
        return Err(format!("`{id}` 已经安装"));
    }
    fs::create_dir_all(mods_root).map_err(|e| e.to_string())?;
    copy_dir(package, &dest)?;
    Ok(dest)
}

/// 删掉 `mods_root/<id>`。id 里不能带路径分隔符。
pub fn uninstall_package(mods_root: &Path, id: &str) -> Result<(), String> {
    if id.contains(['/', '\\']) || !crate::mods_scan::valid_id(id) {
        return Err(format!("拒绝卸载 `{id}`"));
    }
    let dest = mods_root.join(id);
    if !dest.exists() {
        return Err(format!("`{id}` 没有安装"));
    }
    fs::remove_dir_all(&dest).map_err(|e| e.to_string())
}

fn copy_dir(src: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let to = dest.join(entry.file_name());
        let ty = entry.file_type().map_err(|e| e.to_string())?;
        if ty.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), &to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// 宿主进程里已经握手成功的 schema 2 进程。正式二进制从发现接口调用这里。
fn running_table() -> &'static Mutex<HashMap<String, ExternalProc>> {
    static TABLE: std::sync::OnceLock<Mutex<HashMap<String, ExternalProc>>> =
        std::sync::OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 勾选里的 schema 2 包：创建进程后要见到 `READY` 才记入已启动。
///
/// 不再勾选的、本进程起过的那些包在这里结束。schema 1 不进这张表。
pub fn reconcile_protocol(
    rows: &[DiscoveredMod],
    selected: &[String],
) -> (Vec<String>, Vec<String>, Vec<(String, String)>) {
    let mut started = Vec::new();
    let mut stopped = Vec::new();
    let mut failed = Vec::new();
    let wanted: Vec<&DiscoveredMod> = rows
        .iter()
        .filter(|row| {
            row.selectable
                && !row.protocol.is_empty()
                && row.launch_mode.as_deref() == Some("with_app")
                && selected.iter().any(|id| id == &row.id)
        })
        .collect();
    let wanted_ids: Vec<String> = wanted.iter().map(|row| row.id.clone()).collect();
    // 2026-11-28（验收修复）：先回收**已经退出**的进程槽。
    // 原来 running_table 只看 id 在不在表里，子进程退出后仍被当成「运行中」，
    // 于是再次勾选不会重启（HTTP 200 但进程不见了）。
    if let Ok(mut guard) = running_table().lock() {
        guard.retain(|id, proc| {
            if proc.is_alive() {
                true
            } else {
                tracing::info!(target: "mod", mod_id = %id, "外置 Mod 进程已退出，回收运行槽");
                false
            }
        });
    }
    let running = running_ids();
    for id in &running {
        if !wanted_ids.iter().any(|wanted_id| wanted_id == id) && stop_installed(id) {
            stopped.push(id.clone());
        }
    }
    for row in wanted {
        if running_ids().iter().any(|id| id == &row.id) {
            continue;
        }
        let Some(program) = row.program.as_ref() else {
            continue;
        };
        match start_ready(&row.id, program, &row.dir) {
            Ok(()) => started.push(row.id.clone()),
            Err(err) => failed.push((row.id.clone(), err)),
        }
    }
    (started, stopped, failed)
}

pub fn running_ids() -> Vec<String> {
    running_table()
        .lock()
        .map(|guard| guard.keys().cloned().collect())
        .unwrap_or_default()
}

pub fn stop_installed(id: &str) -> bool {
    running_table()
        .lock()
        .ok()
        .and_then(|mut guard| guard.remove(id))
        .is_some()
}

fn start_ready(id: &str, program: &Path, dir: &Path) -> Result<(), String> {
    let mut proc = ExternalProc::spawn(program, dir)?;
    match proc.wait_ready(Duration::from_secs(5)) {
        Handshake::Ready => {
            if let Ok(mut guard) = running_table().lock() {
                guard.insert(id.to_string(), proc);
            }
            Ok(())
        }
        Handshake::Failed(message) => Err(message),
        Handshake::Starting => Err("时限内没有 READY".to_string()),
    }
}

/// 握手结果。`Starting` 表示进程已创建但还没有 `READY`。
#[derive(Debug, PartialEq, Eq)]
pub enum Handshake {
    Starting,
    Ready,
    Failed(String),
}

/// 一个已经拉起、正在等 `READY` 的外置进程。
pub struct ExternalProc {
    child: Child,
    lines: Arc<Mutex<Vec<String>>>,
}

impl ExternalProc {
    /// 启动清单里的程序。不等待就绪。
    pub fn spawn(program: &Path, dir: &Path) -> Result<Self, String> {
        let mut child = Command::new(program)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("启动失败：{e}"))?;
        let lines = Arc::new(Mutex::new(Vec::new()));
        if let Some(out) = child.stdout.take() {
            let sink = Arc::clone(&lines);
            thread::spawn(move || {
                let reader = BufReader::new(out);
                for line in reader.lines().map_while(Result::ok) {
                    if let Ok(mut guard) = sink.lock() {
                        guard.push(line);
                    }
                }
            });
        }
        if let Some(err) = child.stderr.take() {
            let sink = Arc::clone(&lines);
            thread::spawn(move || {
                let reader = BufReader::new(err);
                for line in reader.lines().map_while(Result::ok) {
                    if let Ok(mut guard) = sink.lock() {
                        guard.push(line);
                    }
                }
            });
        }
        Ok(Self { child, lines })
    }

    /// 子进程是否还活着（已退出 = false；不改变就绪判定）。
    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// 进程还在且没看到 `READY` 就是启动中。
    pub fn poll(&mut self) -> Handshake {
        let text = self
            .lines
            .lock()
            .map(|guard| guard.join("\n"))
            .unwrap_or_default();
        if text.lines().any(|line| line.trim() == "READY") {
            return Handshake::Ready;
        }
        if let Some(line) = text.lines().find(|line| line.trim().starts_with("FAIL")) {
            return Handshake::Failed(line.trim().to_string());
        }
        match self.child.try_wait() {
            Ok(Some(status)) => Handshake::Failed(if text.is_empty() {
                format!("进程已退出（{status}），没有 READY")
            } else {
                format!("进程已退出（{status}）：{text}")
            }),
            Ok(None) => Handshake::Starting,
            Err(err) => Handshake::Failed(format!("无法查询进程：{err}")),
        }
    }

    pub fn wait_ready(&mut self, timeout: Duration) -> Handshake {
        let deadline = Instant::now() + timeout;
        loop {
            match self.poll() {
                Handshake::Starting if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(30));
                }
                Handshake::Starting => {
                    return Handshake::Failed("时限内没有 READY".to_string());
                }
                other => return other,
            }
        }
    }

    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for ExternalProc {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::mods_scan::scan;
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
        let mut failed =
            ExternalProc::spawn(bad_row.program.as_ref().unwrap(), &bad_row.dir).unwrap();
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
        let (started, _, failed) = reconcile_protocol(&rows, &["sample-tool".to_string()]);
        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!(started, vec!["sample-tool".to_string()]);
        assert!(running_ids().iter().any(|id| id == "sample-tool"));
        let (started_again, stopped, failed) = reconcile_protocol(&rows, &[]);
        assert!(started_again.is_empty(), "{started_again:?}");
        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!(stopped, vec!["sample-tool".to_string()]);
        assert!(!running_ids().iter().any(|id| id == "sample-tool"));
        let _ = fs::remove_dir_all(&root);
    }
}
