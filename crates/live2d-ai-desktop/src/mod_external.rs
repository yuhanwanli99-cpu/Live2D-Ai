//! schema 2 外置进程包的依赖门、安装和就绪握手。
//!
//! 扫描仍只读清单。进程创建成功只表示「启动中」；stdout 出现单独一行
//! `READY` 之后才是就绪。`FAIL ...` 或进程退出都是可见失败。
//!
//! # 行数豁免（AGENTS.md「源码 ≤500 行，豁免 ≤1000 需头注理由」）
//!
//! 生产部分（`#[cfg(test)] mod tests` 之前）490 行 ≤ 500；内联的安装测试使
//! 文件总行数 872（<1000）。理由：rc.3 M3 的「暂存 → 校验 → 提交」与失败清理
//! 测试必须与生产实现同文件对照，拆出去会让本文件的生产段行数口径不可见。

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use live2d_ai_mod_protocol as protocol;

use crate::mods_scan::DiscoveredMod;
/// 协议 2 实例注册表（停用要先发 shutdown 帧再 kill，令牌在注册表里）。
use crate::web_api::mod_runtime::RuntimeRegistry;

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

/// 宿主进程里已经握手成功的 schema 2 进程。正式二进制从发现接口调用这里。
///
/// 协议 2 的条目额外记令牌与注册表：停用 / 卸载时要**先发 shutdown 帧、
/// 等 ≤2s 再 kill**（协议 §3），令牌随之作废。
struct RunningProc {
    proc: ExternalProc,
    token: Option<String>,
    runtime: Option<Arc<RuntimeRegistry>>,
}

fn running_table() -> &'static Mutex<HashMap<String, RunningProc>> {
    static TABLE: std::sync::OnceLock<Mutex<HashMap<String, RunningProc>>> =
        std::sync::OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 协议 2 启动门需要的宿主侧上下文（真实端口 + 实例注册表）。
///
/// 从 ServerContext 现取：ctx.mod_runtime + ctx.security.port（bind 后的
/// 实际端口，--http-port 0 时也不是 0）。
pub struct Protocol2Host {
    pub runtime: Arc<RuntimeRegistry>,
    pub port: u16,
}

/// 协议 1 的 READY 等待上限（既有语义，逐字不变）。
const READY_TIMEOUT: Duration = Duration::from_secs(5);
/// 协议 2 的 hello 握手等待上限（协议 §3：与 READY 各自 5s）。
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

/// 勾选里的 schema 2 包：创建进程后要见到 READY 才记入已启动。
///
/// 协议 1：只等 stdout READY（pull 路径逐字不变）。
/// 协议 2：READY 之后还要等 hello 握手（两者都过才进 started[]，否则 kill、
/// 清理实例、进 failed[].reason）。不支持的协议串在 spawn **之前**拒绝，
/// 原因用协议 crate 的 incompatible_message。
///
/// 不再勾选的、本进程起过的那些包在这里结束。schema 1 不进这张表。
pub fn reconcile_protocol(
    rows: &[DiscoveredMod],
    selected: &[String],
    host: &Protocol2Host,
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
    // 协议 2：进程退出要同步进实例状态（handshake=error + 原因），
    // GET /api/v1/mods/runtime 才看得见「进程没了」。
    if let Ok(mut guard) = running_table().lock() {
        guard.retain(|id, running| {
            if running.proc.is_alive() {
                true
            } else {
                if let (Some(token), Some(runtime)) =
                    (running.token.as_deref(), running.runtime.as_ref())
                {
                    runtime.process_exited(token);
                }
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
        match start_one(row, host) {
            Ok(()) => started.push(row.id.clone()),
            Err(err) => failed.push((row.id.clone(), err)),
        }
    }
    (started, stopped, failed)
}

/// 按清单协议串分流：1 = 基础进程包（逐字不变），2 = 能力协议。
fn start_one(row: &DiscoveredMod, host: &Protocol2Host) -> Result<(), String> {
    let Some(program) = row.program.as_ref() else {
        return Err("清单没有可执行入口".to_string());
    };
    match row.protocol.as_str() {
        protocol::PROTOCOL_V1 => start_ready_v1(&row.id, program, &row.dir),
        protocol::PROTOCOL_V2 => start_ready_v2(&row.id, &row.version, program, &row.dir, host),
        other => Err(protocol::incompatible_message(other)),
    }
}

pub fn running_ids() -> Vec<String> {
    running_table()
        .lock()
        .map(|guard| guard.keys().cloned().collect())
        .unwrap_or_default()
}

pub fn stop_installed(id: &str) -> bool {
    let running = running_table()
        .lock()
        .ok()
        .and_then(|mut guard| guard.remove(id));
    let Some(running) = running else {
        return false;
    };
    if let (Some(token), Some(runtime)) = (running.token.as_deref(), running.runtime.as_ref()) {
        // 协议 §3：先发 WS shutdown 帧，等连接退出 ≤2s，再 kill。
        runtime.request_shutdown(token, "host_stop");
        if !runtime.wait_streams_closed(token, Duration::from_secs(2)) {
            tracing::warn!(
                target: "mod",
                mod_id = %id,
                "事件流连接未在 2s 内退出，直接 kill 进程"
            );
        }
        runtime.finish_shutdown(token);
    }
    // Drop ExternalProc → kill + wait（协议 1 的停止路径逐字不变）。
    drop(running);
    true
}

/// 协议 1：spawn + 等 stdout READY（逐字保持既有行为）。
fn start_ready_v1(id: &str, program: &Path, dir: &Path) -> Result<(), String> {
    let mut proc = ExternalProc::spawn(program, dir)?;
    match proc.wait_ready(READY_TIMEOUT) {
        Handshake::Ready => {
            if let Ok(mut guard) = running_table().lock() {
                guard.insert(
                    id.to_string(),
                    RunningProc {
                        proc,
                        token: None,
                        runtime: None,
                    },
                );
            }
            Ok(())
        }
        Handshake::Failed(message) => Err(message),
        Handshake::Starting => Err("时限内没有 READY".to_string()),
    }
}

/// 协议 2：注入启动上下文 → spawn → READY(5s) 与 hello(5s) 双门。
///
/// 失败路径统一 **kill + 清理实例**：不把半启动的进程或令牌留在运行表里
///（否则下次勾选会被「已在运行」挡住，或者旧令牌还能打端点）。
fn start_ready_v2(
    id: &str,
    version: &str,
    program: &Path,
    dir: &Path,
    host: &Protocol2Host,
) -> Result<(), String> {
    if host.port == 0 {
        return Err("宿主 HTTP 端口尚未绑定，拒绝注入启动上下文".to_string());
    }
    let lease = host.runtime.begin_spawn(id, protocol::PROTOCOL_V2);
    let context = protocol::LaunchContext {
        host_url: format!("http://127.0.0.1:{}", host.port),
        token: lease.token.clone(),
        mod_id: id.to_string(),
        mod_version: version.to_string(),
        protocol: protocol::PROTOCOL_V2.to_string(),
        instance: lease.instance,
    };
    let mut proc = match ExternalProc::spawn_with_env(program, dir, &launch_env(&context)) {
        Ok(proc) => proc,
        Err(err) => {
            host.runtime.abort(&lease.token);
            return Err(err);
        }
    };
    host.runtime
        .mark_spawned(&lease.token, proc.pid(), proc.log_sink());
    match proc.wait_ready(READY_TIMEOUT) {
        Handshake::Ready => {}
        Handshake::Failed(message) => {
            proc.stop();
            host.runtime.abort(&lease.token);
            return Err(format!("handshake_timeout：READY 门未通过（{message}）"));
        }
        Handshake::Starting => {
            proc.stop();
            host.runtime.abort(&lease.token);
            return Err("handshake_timeout：READY 门未通过（时限内没有 READY）".to_string());
        }
    }
    if let Err(reason) = host.runtime.wait_hello(&lease.token, HELLO_TIMEOUT) {
        proc.stop();
        host.runtime.abort(&lease.token);
        return Err(format!("handshake_timeout：hello 门未通过（{reason}）"));
    }
    if let Ok(mut guard) = running_table().lock() {
        guard.insert(
            id.to_string(),
            RunningProc {
                proc,
                token: Some(lease.token),
                runtime: Some(Arc::clone(&host.runtime)),
            },
        );
    }
    Ok(())
}

/// 协议 2 启动上下文 → 环境变量（纯函数：单测钉住六个变量名与取值）。
pub fn launch_env(context: &protocol::LaunchContext) -> Vec<(String, String)> {
    vec![
        (
            protocol::env::HOST_URL.to_string(),
            context.host_url.clone(),
        ),
        (protocol::env::TOKEN.to_string(), context.token.clone()),
        (protocol::env::MOD_ID.to_string(), context.mod_id.clone()),
        (
            protocol::env::MOD_VERSION.to_string(),
            context.mod_version.clone(),
        ),
        (
            protocol::env::PROTOCOL.to_string(),
            context.protocol.clone(),
        ),
        (
            protocol::env::INSTANCE.to_string(),
            context.instance.to_string(),
        ),
    ]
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
        Self::spawn_with_env(program, dir, &[])
    }

    /// 启动程序并**追加**注入环境变量（协议 2 的启动上下文；协议 1 传空表）。
    ///
    /// 其余环境继承宿主进程：Mod 需要 PATH / TEMP 等系统变量才能跑；
    /// 这里只追加六个 LIVE2D_MOD_* 变量，不覆盖系统变量。
    pub fn spawn_with_env(
        program: &Path,
        dir: &Path,
        envs: &[(String, String)],
    ) -> Result<Self, String> {
        let mut command = Command::new(program);
        command
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in envs {
            command.env(key, value);
        }
        let mut child = command.spawn().map_err(|e| format!("启动失败：{e}"))?;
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

    /// 子进程 pid（协议 2 启动上下文 / 状态端点用；协议 1 不读它）。
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// stdout/stderr 行缓冲句柄（status 的 log_tail 读同一份；协议 1 不读）。
    pub fn log_sink(&self) -> Arc<Mutex<Vec<String>>> {
        Arc::clone(&self.lines)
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

    /// 协议 2 启动门的宿主上下文（端口 0 = 未绑定，用来验证拒绝路径）。
    fn test_host() -> Protocol2Host {
        Protocol2Host {
            runtime: RuntimeRegistry::new(),
            port: 0,
        }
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
        let host = Protocol2Host {
            runtime: RuntimeRegistry::new(),
            port: 18080,
        };
        let (started, stopped, failed) =
            reconcile_protocol(&rows, &["future-tool".to_string()], &host);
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

}
