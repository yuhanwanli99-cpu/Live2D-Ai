//! schema 2 外置进程包的依赖门、安装和就绪握手。
//!
//! 扫描仍只读清单。进程创建成功只表示「启动中」；stdout 出现单独一行
//! `READY` 之后才是就绪。`FAIL ...` 或进程退出都是可见失败。
//!
//! # 行数豁免（AGENTS.md「源码 ≤500 行，豁免 ≤1000 需头注理由」）
//!
//! 2026-11-29（S6）：协议 2 的运行表 / 启动门 / 停止路径已拆到子模块
//! [`protocol2`]（mod_external/protocol2.rs），本文件只剩安装、扫描与通用
//! 进程封装（ExternalProc）＋内联安装测试。生产段约 460 行 ≤ 500；文件总行数
//! 约 880（<1000）。理由：rc.3 M3 的「暂存 → 校验 → 提交」与失败清理测试
//! 必须与生产实现同文件对照，拆出去会让本文件的生产段行数口径不可见。

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::mods_scan::DiscoveredMod;

mod control;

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

/// 把一份包目录装成 `mods_root/<清单 id>`：校验源包 → 同一文件系统暂存 →
/// 逐字节校验 → `rename` 提交。失败不创建最终目录、不留暂存目录、不动已有包。
///
/// 2026-11-28（rc.3 M3 验收修复）：rc.2 直接往最终目录复制，复制中途失败会
/// 留下半成品，同 ID 的有效包重试因此被误报「已经安装」。
pub fn install_package(mods_root: &Path, package: &Path) -> Result<PathBuf, String> {
    let id = validate_package(package)?;
    fs::create_dir_all(mods_root).map_err(|e| format!("创建 mods 目录失败：{e}"))?;
    let dest = mods_root.join(&id);
    if dest.exists() {
        return Err(format!("`{id}` 已经安装"));
    }
    let staging = create_staging_dir(mods_root, &id)?;
    match stage_and_commit(package, &id, &staging, &dest) {
        Ok(()) => Ok(dest),
        Err(reason) => {
            // 任何失败路径都必须删掉本次暂存目录；清理失败不掩盖安装失败。
            match fs::remove_dir_all(&staging) {
                Ok(()) => Err(reason),
                Err(err) => Err(format!("{reason}；清理临时目录失败：{err}")),
            }
        }
    }
}

/// 校验源包并取清单 id（清单是唯一真源：目录名可带版本，安装目录仍用 `id`）。
/// 全部验证都在创建暂存目录之前完成，失败不产生任何目录。
fn validate_package(package: &Path) -> Result<String, String> {
    let meta = fs::metadata(package).map_err(|e| format!("源包不存在或不可读：{e}"))?;
    if !meta.is_dir() {
        return Err(format!("源包不是目录：{}", package.display()));
    }
    let text = fs::read_to_string(package.join("mod.toml"))
        .map_err(|e| format!("读清单 `mod.toml` 失败：{e}"))?;
    let doc = crate::mods_scan_toml::parse(&text).map_err(|e| format!("清单解析失败：{e}"))?;
    let id = doc
        .top
        .get("id")
        .and_then(|value| value.as_str())
        .ok_or_else(|| "清单缺少字符串 `id`".to_string())?;
    if !crate::mods_scan::valid_id(id) {
        return Err(format!("清单 `id` 不合法：`{id}`"));
    }
    Ok(id.to_string())
}

/// 复制进暂存目录并提交；返回 `Err` 时暂存目录由调用方删除。
fn stage_and_commit(package: &Path, id: &str, staging: &Path, dest: &Path) -> Result<(), String> {
    copy_dir(package, staging)?;
    #[cfg(test)]
    test_inject_failure(id)?;
    verify_tree(package, staging)?;
    // 提交前再查一次：复制期间可能有另一路安装抢先落位。
    if dest.exists() {
        return Err(format!("`{id}` 已经安装"));
    }
    fs::rename(staging, dest).map_err(|e| format!("提交安装失败：{e}"))
}

/// 在 `mods_root` 下建唯一暂存目录 `.install-<id>-<pid>-<n>`（`.` 开头 =
/// 扫描跳过；与最终目录同一文件系统，`rename` 不跨设备）。
fn create_staging_dir(mods_root: &Path, id: &str) -> Result<PathBuf, String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    for _ in 0..100 {
        let name = format!(
            ".install-{id}-{pid}-{}",
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let path = mods_root.join(name);
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(format!("创建安装暂存目录失败：{err}")),
        }
    }
    Err("无法创建安装暂存目录".to_string())
}

/// 暂存树与源包逐项比对：相对目录 / 文件集合一致、大小一致、内容逐字节一致。
fn verify_tree(source: &Path, staged: &Path) -> Result<(), String> {
    verify_dir(source, staged, "")
}

fn verify_dir(source: &Path, staged: &Path, rel: &str) -> Result<(), String> {
    let expected = read_entries(source)?;
    let actual = read_entries(staged)?;
    if expected.len() != actual.len() {
        return Err(format!("复制后条目数不一致：`{rel}`"));
    }
    for (name, want_dir) in expected {
        let shown = name.to_string_lossy();
        let shown = if rel.is_empty() {
            shown.into_owned()
        } else {
            format!("{rel}/{shown}")
        };
        let Some(actual_dir) = actual.get(&name) else {
            return Err(format!("复制不完整：缺少 `{shown}`"));
        };
        if want_dir != *actual_dir {
            return Err(format!("复制后类型不一致：`{shown}`"));
        }
        if want_dir {
            verify_dir(&source.join(&name), &staged.join(&name), &shown)?;
        } else {
            let (from, to) = (source.join(&name), staged.join(&name));
            let bytes = |path: &Path| {
                fs::metadata(path)
                    .map(|meta| meta.len())
                    .map_err(|e| e.to_string())
            };
            if bytes(&from)? != bytes(&to)? {
                return Err(format!("复制后大小不一致：`{shown}`"));
            }
            if !same_contents(&from, &to)? {
                return Err(format!("复制后内容不一致：`{shown}`"));
            }
        }
    }
    Ok(())
}

/// 一层的条目名 → 是否目录。符号链接等特殊条目直接判失败（不跟随、不跳过）。
fn read_entries(dir: &Path) -> Result<BTreeMap<OsString, bool>, String> {
    let mut out = BTreeMap::new();
    let entries =
        fs::read_dir(dir).map_err(|e| format!("读取目录 `{}` 失败：{e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let ty = entry.file_type().map_err(|e| e.to_string())?;
        if !ty.is_dir() && !ty.is_file() {
            return Err(format!(
                "源包里有不支持的条目：`{}`",
                entry.path().display()
            ));
        }
        out.insert(entry.file_name(), ty.is_dir());
    }
    Ok(out)
}

/// 两个文件是否逐字节一致（BufReader 流式比较，不把整个文件读进内存）。
fn same_contents(left: &Path, right: &Path) -> Result<bool, String> {
    let mut left = BufReader::new(fs::File::open(left).map_err(|e| e.to_string())?);
    let mut right = BufReader::new(fs::File::open(right).map_err(|e| e.to_string())?);
    loop {
        let left_buf = left.fill_buf().map_err(|e| e.to_string())?;
        let right_buf = right.fill_buf().map_err(|e| e.to_string())?;
        if left_buf.is_empty() || right_buf.is_empty() {
            return Ok(left_buf.is_empty() && right_buf.is_empty());
        }
        let len = left_buf.len().min(right_buf.len());
        if left_buf[..len] != right_buf[..len] {
            return Ok(false);
        }
        left.consume(len);
        right.consume(len);
    }
}

pub fn installed_package_dir(mods_root: &Path, id: &str) -> Result<PathBuf, String> {
    if id.contains(['/', '\\']) || !crate::mods_scan::valid_id(id) {
        return Err(format!("拒绝卸载 `{id}`"));
    }
    let dest = mods_root.join(id);
    let meta =
        fs::symlink_metadata(&dest).map_err(|err| format!("无法读取已安装的 `{id}`：{err}"))?;
    if !meta.file_type().is_dir() {
        return Err(format!("`{id}` 的安装路径不是普通目录"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(format!("`{id}` 的安装路径是重解析点"));
        }
    }
    Ok(dest)
}

/// 删掉 `mods_root/<id>`。
pub fn uninstall_package(mods_root: &Path, id: &str) -> Result<(), String> {
    let dest = installed_package_dir(mods_root, id)?;
    fs::remove_dir_all(&dest).map_err(|e| e.to_string())
}

/// 把 `src` 整棵复制进 `dest`。特殊条目直接报错，不静默跳过。
fn copy_dir(src: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let to = dest.join(entry.file_name());
        let ty = entry.file_type().map_err(|e| e.to_string())?;
        if ty.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), &to)
                .map_err(|e| format!("复制 `{}` 失败：{e}", entry.path().display()))?;
        } else {
            return Err(format!(
                "源包里有不支持的条目：`{}`",
                entry.path().display()
            ));
        }
    }
    Ok(())
}

/// 协议 2 的运行表 / 启动门 / 停止路径拆到子模块（2026-11-29，见该文件头注）。
mod protocol2;
pub use self::protocol2::{
    Protocol2Host, call_process, dispatch_event, proc_alive, reconcile_protocol, stop_installed,
};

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
    #[cfg(windows)]
    job: crate::folder_job::Job,
    lines: Arc<Mutex<Vec<String>>>,
    control: Option<Arc<control::Control>>,
}

impl ExternalProc {
    /// 启动清单里的程序。不等待就绪。
    pub fn spawn(program: &Path, dir: &Path) -> Result<Self, String> {
        Self::spawn_with_env(program, dir, &[])
    }

    /// 启动程序并**追加**注入环境变量（协议 2 的启动上下文；协议 1 传空表）。
    ///
    /// Windows 子进程沿用宿主的 Mod 环境白名单，并持有父进程 Job。
    pub fn spawn_with_env(
        program: &Path,
        dir: &Path,
        envs: &[(String, String)],
    ) -> Result<Self, String> {
        let mut command = Command::new(program);
        command
            .current_dir(dir)
            .stdin(if envs.is_empty() {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            command.env_clear();
            for (key, value) in
                crate::host_layout::collect_child_env(true, |key| std::env::var_os(key))
            {
                command.env(key, value);
            }
        }
        for (key, value) in envs {
            command.env(key, value);
        }
        #[cfg(windows)]
        let (mut child, job) = spawn_owned_process(&mut command)?;
        #[cfg(not(windows))]
        let mut child = command.spawn().map_err(|e| format!("启动失败：{e}"))?;
        let lines = Arc::new(Mutex::new(Vec::new()));
        let (control, replies) = match child.stdin.take() {
            Some(stdin) => {
                let (control, replies) = control::Control::new(stdin);
                (Some(Arc::new(control)), Some(replies))
            }
            None => (None, None),
        };
        if let Some(out) = child.stdout.take() {
            let sink = Arc::clone(&lines);
            thread::spawn(move || {
                let reader = BufReader::new(out);
                for line in reader.lines().map_while(Result::ok) {
                    if let Some(raw) = line.strip_prefix(live2d_ai_mod_protocol::STDIO_REPLY_PREFIX)
                    {
                        if let (Some(replies), Ok(reply)) = (&replies, serde_json::from_str(raw)) {
                            let _ = replies.try_send(reply);
                        }
                        continue;
                    }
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
        Ok(Self {
            child,
            #[cfg(windows)]
            job,
            lines,
            control,
        })
    }

    /// 子进程 pid（协议 2 启动上下文 / 状态端点用；协议 1 不读它）。
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// stdout/stderr 行缓冲句柄（status 的 log_tail 读同一份；协议 1 不读）。
    pub fn log_sink(&self) -> Arc<Mutex<Vec<String>>> {
        Arc::clone(&self.lines)
    }

    fn advertised_control(&self) -> Option<Arc<control::Control>> {
        let lines = self.lines.lock().ok()?;
        lines
            .iter()
            .any(|line| line == live2d_ai_mod_protocol::STDIO_CONTROL_READY)
            .then(|| self.control.clone())
            .flatten()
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
        #[cfg(windows)]
        self.job.terminate();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(windows)]
fn spawn_owned_process(command: &mut Command) -> Result<(Child, crate::folder_job::Job), String> {
    use std::os::windows::process::CommandExt;

    command.creation_flags(crate::folder_spawn::CHILD_CREATION_FLAGS);
    let mut child = command
        .spawn()
        .map_err(|error| format!("启动失败：{error}"))?;
    let start = crate::folder_job::Job::attach(&child)
        .ok_or_else(|| "功能包无法加入宿主管理的 Windows 进程组".to_string())
        .and_then(|job| {
            crate::win32_proc::resume_primary_thread(&child)
                .map_err(|error| format!("启动失败：子进程无法恢复运行（{error}）"))?;
            Ok(job)
        });
    if start.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    start.map(|job| (child, job))
}

impl Drop for ExternalProc {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 测试专用：跨测试模块串行化「会动协议 2 / 外置进程运行表」的用例。
///
/// running_table 是**进程级全局**：mod_external 与 web_api::mods_routes 两个
/// 测试模块并行时，一方的 reconcile 会把另一方起的包当成「未勾选」停掉，
/// 表现为与代码无关的假失败。生产路径由 protocol2 的 RECONCILE_LOCK 串行化；
/// 测试这里用一个等价的可显式获取的锁。
#[cfg(test)]
static TEST_SERIAL: Mutex<()> = Mutex::new(());

/// 取测试串行锁（Drop 释放）。
#[cfg(test)]
pub(crate) fn test_serial_guard() -> std::sync::MutexGuard<'static, ()> {
    TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// 仅测试：按 id 注入「复制完成、校验之前」的失败。root 环境复现不了权限
/// 失败时用它兜底；清理走的是与真实失败完全同一段代码。
#[cfg(test)]
static TEST_FAIL_ID: Mutex<Option<String>> = Mutex::new(None);

#[cfg(test)]
fn test_inject_failure(id: &str) -> Result<(), String> {
    let mut guard = TEST_FAIL_ID
        .lock()
        .map_err(|_| "测试注入锁中毒".to_string())?;
    if guard.as_deref() == Some(id) {
        *guard = None;
        return Err(format!("测试注入：`{id}` 复制后提交失败"));
    }
    Ok(())
}

#[cfg(all(test, unix))]
#[path = "mod_external/tests.rs"]
mod tests;
#[cfg(all(test, unix))]
#[path = "mod_external/tests_protocol2.rs"]
mod tests_protocol2;
