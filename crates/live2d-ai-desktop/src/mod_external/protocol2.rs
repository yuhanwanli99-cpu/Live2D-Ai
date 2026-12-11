//! 协议 2 的启动 / 停止 / 环境变量注入（自 mod_external.rs 拆出，2026-11-29）。
//!
//! 拆分原因：S6 给 `mod_external.rs` 加了协议 2 的实例注册、双门握手、shutdown
//! 帧与停用路径后，文件越过 1000 行硬门禁。这里只放「运行表 + 启动门 + 停止」，
//! 安装 / 扫描 / 通用进程封装（ExternalProc）仍留在父模块——两边各自的
//! 单测也留在父文件的 tests 模块（同一段代码同一套假包脚手架）。
//!
//! # 与协议 1 的边界
//!
//! 协议 1 走 [`start_ready_v1`]：只 spawn + 等 stdout READY，不建实例、不注入
//! 环境变量、不进协议 2 状态面——逐字保持 M3 已验行为。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use live2d_ai_mod_protocol as protocol;

use super::{ExternalProc, Handshake};
use crate::mods_scan::DiscoveredMod;
use crate::web_api::mod_runtime::RuntimeRegistry;

/// 宿主进程里已经握手成功的 schema 2 进程。正式二进制从发现接口调用这里。
///
/// 协议 2 的条目额外记令牌与注册表：停用 / 卸载时要**先发 shutdown 帧、
/// 等 ≤2s 再 kill**（协议 §3），令牌随之作废。
struct RunningProc {
    proc: ExternalProc,
    token: Option<String>,
    runtime: Option<Arc<RuntimeRegistry>>,
    topics: Vec<String>,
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
    /// READY 门限（生产 5s；单测可缩短以验失败路径）。
    pub ready_timeout: Duration,
    /// hello 门限（生产 5s；单测可缩短以验失败路径）。
    pub hello_timeout: Duration,
    pub function_timeout: Duration,
    pub main_stage_lock: Option<PathBuf>,
}

impl Protocol2Host {
    /// READY 与 hello 各等 5s，随后单独等功能就绪。
    pub fn new(runtime: Arc<RuntimeRegistry>, port: u16) -> Self {
        Self {
            runtime,
            port,
            ready_timeout: DEFAULT_READY_TIMEOUT,
            hello_timeout: DEFAULT_HELLO_TIMEOUT,
            function_timeout: Duration::from_secs(32),
            main_stage_lock: None,
        }
    }
}

/// 启动 / 停止的进程级串行锁。
///
/// 2026-11-29（S6）：POST /api/v1/mods/discovered 的启动门要等子进程 hello，
/// 已改成独立线程处理（否则 accept 循环自我死锁）。于是同一时刻可能出现两个
/// reconcile——两边都先看到「未运行」再各 spawn 一次。旧实现是单线程循环，
/// 不存在这个窗口；这把锁把「检查运行表 → spawn → 登记」恢复成原子的。
/// 锁只护 reconcile / stop，不挡 hello / ready / call。
static RECONCILE_LOCK: Mutex<()> = Mutex::new(());

/// 协议 1 的 READY 等待上限（既有语义，逐字不变）。
const DEFAULT_READY_TIMEOUT: Duration = Duration::from_secs(5);
/// 协议 2 的 hello 握手等待上限（协议 §3：与 READY 各自 5s）。
const DEFAULT_HELLO_TIMEOUT: Duration = Duration::from_secs(5);

/// 勾选里的 schema 2 包：创建进程后要见到 READY 才记入已启动。
///
/// 协议 1：只等 stdout READY（pull 路径逐字不变）。
/// 协议 2：READY 之后还要等 hello 和功能就绪（全部通过才进 started[]，否则 kill、
/// 清理实例、进 failed[].reason）。不支持的协议串在 spawn **之前**拒绝，
/// 原因用协议 crate 的 incompatible_message。
///
/// 不再勾选的、本进程起过的那些包在这里结束。schema 1 不进这张表。
pub fn reconcile_protocol(
    rows: &[DiscoveredMod],
    selected: &[String],
    host: &Protocol2Host,
) -> (Vec<String>, Vec<String>, Vec<(String, String)>) {
    // 并发 discovered 请求（独立线程）不得双启同一个包；只串行化启停，
    // 不挡协议端点（hello 必须能在等待期间进来）。
    let _reconcile = RECONCILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
                    clear_prompt_owner(runtime, id);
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
        let _appearance = if row.id == "desk-pet" {
            match host
                .main_stage_lock
                .as_deref()
                .map(|path| crate::local_mods::lock_file(path, Duration::ZERO))
                .transpose()
            {
                Ok(lock) => lock,
                Err(error) => {
                    failed.push((
                        row.id.clone(),
                        format!("主舞台正在使用或无法核对状态，请从主窗口切换到桌宠：{error}"),
                    ));
                    continue;
                }
            }
        } else {
            None
        };
        let preflight = preflight_model(row, host);
        if let Err(ref message) = preflight {
            host.runtime
                .record_model_preflight_failure(&row.id, message);
        }
        if let Some((reason, model_preflight_failed)) = host.runtime.blocked_start(&row.id) {
            if model_preflight_failed && preflight.is_ok() {
                host.runtime.allow_start_retry(&row.id);
            } else {
                failed.push((row.id.clone(), reason));
                continue;
            }
        }
        match start_one(row, host) {
            Ok(()) => started.push(row.id.clone()),
            Err(err) => failed.push((row.id.clone(), err)),
        }
    }
    (started, stopped, failed)
}

fn preflight_model(row: &DiscoveredMod, host: &Protocol2Host) -> Result<(), String> {
    if row.id != "desk-pet" || row.protocol != protocol::PROTOCOL_V2 {
        return Ok(());
    }
    let caps = host.runtime.capabilities();
    let Some(catalog) = caps.model_catalog.and_then(|catalog| catalog.catalog()) else {
        return Err("宿主未提供模型目录，请检查模型库".to_string());
    };
    let config = caps.config_get.map(|get| get(&row.id)).unwrap_or_default();
    let model = catalog
        .model_path(config["skin"].as_str())
        .ok_or_else(|| "桌宠模型路径无效，请重新选择模型".to_string())?;
    l2d::asset::ModelPackage::preflight(&model)
        .map_err(|error| format!("{}：{error}。请补齐资源或在模型库选择模型", model.display()))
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

/// 运行表里的进程是否还活着（`None` = 该 id 不在运行表）。
///
/// 给 `GET /api/v1/mods/runtime` 的状态探测用：崩溃 / 被外部杀的实例要能在
/// 状态里变成 `exited`，而不是继续报 ready。
pub fn proc_alive(id: &str) -> Option<bool> {
    let mut guard = running_table().lock().ok()?;
    guard.get_mut(id).map(|proc| proc.proc.is_alive())
}

pub fn running_ids() -> Vec<String> {
    running_table()
        .lock()
        .map(|guard| guard.keys().cloned().collect())
        .unwrap_or_default()
}

/// 只在进程显式声明命令能力后发送，避免改变既有桌宠和协议 1 的行为。
pub fn call_process(
    id: &str,
    method: &str,
    params: serde_json::Value,
) -> Option<Result<serde_json::Value, protocol::ProtocolError>> {
    let control = running_table()
        .lock()
        .ok()?
        .get(id)?
        .proc
        .advertised_control()?;
    Some(control.call(method, params, Duration::from_secs(8)))
}

pub fn dispatch_event(topic: &str, payload: &str, session: Option<&str>) {
    let subscribed: Vec<_> = running_table()
        .lock()
        .map(|guard| {
            guard
                .iter()
                .filter_map(|(id, running)| {
                    if !running.topics.iter().any(|item| item == topic) {
                        return None;
                    }
                    Some((id.clone(), running.proc.advertised_control()?))
                })
                .collect()
        })
        .unwrap_or_default();
    let params = serde_json::json!({"topic":topic,"payload":payload,"session":session});
    for (id, control) in subscribed {
        if let Err(error) = control.call("event", params.clone(), Duration::from_millis(600)) {
            tracing::warn!(target: "mod", %id, topic, code = %error.code, "功能包事件未完成");
        }
    }
}

fn clear_prompt_owner(runtime: &RuntimeRegistry, id: &str) {
    if let Some(prompts) = runtime.capabilities().session_prompts {
        prompts.clear_owner(&protocol::process_prompt_owner(id));
    }
}

pub fn stop_installed(id: &str) -> bool {
    let running = running_table()
        .lock()
        .ok()
        .and_then(|mut guard| guard.remove(id));
    let Some(running) = running else {
        return false;
    };
    if let Some(control) = running.proc.advertised_control() {
        let _ = control.call("shutdown", serde_json::Value::Null, Duration::from_secs(2));
    }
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
        clear_prompt_owner(runtime, id);
    }
    // Drop ExternalProc → kill + wait（协议 1 的停止路径逐字不变）。
    drop(running);
    true
}

/// 协议 1：spawn + 等 stdout READY（逐字保持既有行为）。
fn start_ready_v1(id: &str, program: &Path, dir: &Path) -> Result<(), String> {
    let mut proc = ExternalProc::spawn(program, dir)?;
    match proc.wait_ready(DEFAULT_READY_TIMEOUT) {
        Handshake::Ready => {
            if let Ok(mut guard) = running_table().lock() {
                guard.insert(
                    id.to_string(),
                    RunningProc {
                        proc,
                        token: None,
                        runtime: None,
                        topics: Vec::new(),
                    },
                );
            }
            Ok(())
        }
        Handshake::Failed(message) => Err(message),
        Handshake::Starting => Err("时限内没有 READY".to_string()),
    }
}

/// 协议 2：注入启动上下文，依次等待 READY、hello 和功能就绪。
///
/// 失败路径统一 **kill + 清理实例**：不把半启动的进程或令牌留在运行表里
/// （否则下次勾选会被「已在运行」挡住，或者旧令牌还能打端点）。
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
    let mut env = launch_env(&context);
    if let Some(root) = dir.parent().and_then(Path::parent) {
        env.push((
            "LIVE2D_MOD_DATA_DIR".to_owned(),
            root.join("mod-data")
                .join(id)
                .to_string_lossy()
                .into_owned(),
        ));
    }
    let mut proc = match ExternalProc::spawn_with_env(program, dir, &env) {
        Ok(proc) => proc,
        Err(err) => {
            host.runtime.abort(&lease.token);
            return Err(err);
        }
    };
    host.runtime
        .mark_spawned(&lease.token, proc.pid(), proc.log_sink());
    tracing::info!(
        target: "mod", mod_id = id, instance = lease.instance, pid = proc.pid(), "启动功能包"
    );
    match proc.wait_ready(host.ready_timeout) {
        Handshake::Ready => {}
        Handshake::Failed(message) => {
            proc.stop();
            host.runtime.abort_start(&lease.token);
            return Err(format!("handshake_timeout：READY 门未通过（{message}）"));
        }
        Handshake::Starting => {
            proc.stop();
            host.runtime.abort_start(&lease.token);
            return Err("handshake_timeout：READY 门未通过（时限内没有 READY）".to_string());
        }
    }
    if let Err(reason) = host.runtime.wait_hello(&lease.token, host.hello_timeout) {
        proc.stop();
        host.runtime.abort_start(&lease.token);
        return Err(format!("handshake_timeout：hello 门未通过（{reason}）"));
    }
    if let Err(reason) =
        host.runtime
            .wait_function_ready(&lease.token, host.function_timeout, || proc.is_alive())
    {
        proc.stop();
        host.runtime.abort_start(&lease.token);
        clear_prompt_owner(&host.runtime, id);
        return Err(reason);
    }
    let topics = proc
        .advertised_control()
        .and_then(|control| {
            control
                .call(
                    "subscriptions",
                    serde_json::Value::Null,
                    Duration::from_secs(2),
                )
                .ok()
        })
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    if let Ok(mut guard) = running_table().lock() {
        guard.insert(
            id.to_string(),
            RunningProc {
                proc,
                token: Some(lease.token),
                runtime: Some(Arc::clone(&host.runtime)),
                topics,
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
