//! 配置文件热重载文件监听器（2026-08-31）。
//!
//! 用 `notify` 跨平台监听 `live2d-ai.toml`（以及 **`.env` 密钥文件**）的外部修改
//! （如用户手动编辑），检测到变更后触发 supervisor reload，实现真正的热重载。
//!
//! 2026-09-12（rc.2）：监视集加入 `.env`。密钥的真源是 `.env`（见
//! `live2d_ai_runtime::secrets`），用户手改它之后必须能生效；否则「改完 key
//! 还是 401」会以另一种形式回来。`post_reload` 钩子因此要**同时**刷新设置快照
//! 与密钥快照（调用方负责，见 `cli_entry`）。
//!
//! 2026-11-19（0.7.0 P1.4）：`.env` **不再**取「配置同目录」——配置可能在
//! exe 目录 / HOME / APPDATA，密钥文件按 `secrets::env_file_path()` 的锚定路径
//! 走，两者可以是不同目录。监听计划因此升级为「目录集合 + (目录, 文件名)」。
//!
//! 设计：
//! - 后台线程跑 `notify` 事件循环（`notify::recommended_watcher`）。
//! - 监听配置文件与密钥文件的**父目录**（notify 只能监听目录），过滤出目标文件事件。
//! - 防抖：事件触发后等待 `debounce_ms`，期间的事件合并为一次 reload。
//! - 通过 `SupervisorHandle::reload()` 触发热重载（线程安全：原子标志 + channel）。
//!
//! # 一代配置的收口顺序（M1R4R）
//!
//! 一次外部修改要让 **supervisor / StatusContext / pet HOST** 看到同一代配置：
//!
//! 1. reload 自身在解析配置**之前**刷新 `.env` 密钥快照（见
//!    `supervisor::reload::rebuild_engine_from_config`）——引擎不会用旧 key；
//! 2. reload **确认成功**后才刷 `StatusContext` 设置快照（`post_reload`），
//!    它的返回值是**真实结果**；
//! 3. 快照刷新成功才刷 `host_refresh`（桌宠桥缓存的 ASR key）。reload 失败 /
//!    超时 / 快照失败一律不刷——宁可保持旧的一代，也不制造「引擎旧、桥新」。
//!
//! # 延迟完成与 trailing dirty
//!
//! `reload_reported` 最长等 5s：supervisor 在飞一轮时结果会推迟。超时后本
//! 线程记下**请求代次**继续轮询 `reload_completed_generation()`——迟到成功
//! 最终仍会收口（不需要用户再手改一次文件）。等待期间与防抖期间的新事件
//! **不丢弃**：它们留在 channel 里，收口后触发下一轮（读取最新磁盘内容）。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::supervisor::SupervisorHandle;

/// `reload_reported` 的等待上限。reload 只做读盘 + 本地构造（无网络往返），
/// 5s 足够宽；supervisor 长时间忙（在飞对话轮）时超时 → 转为按代次轮询。
const RELOAD_REPORT_TIMEOUT: Duration = Duration::from_secs(5);

/// 事件循环轮询间隔（同时决定「迟到完成」的收口延迟上界）。
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// 文件监听器句柄（drop 时停止监听线程）。
pub struct FileWatcher {
    /// 停止标志：true = 线程退出。
    stop_flag: Arc<AtomicBool>,
    /// 监听线程 join handle。
    handle: Option<std::thread::JoinHandle<()>>,
    /// 线程退出信号：Drop 用它做**有上界**等待（不被在飞 reload / 钩子拖住）。
    done_rx: std::sync::mpsc::Receiver<()>,
}

/// 外部修改被接受后要做的**副作用**（快照刷新）。
///
/// 实参 = **本次事件时**的 supervisor 句柄（首跑窗口 = `None`）。有句柄时
/// 钩子必须用 `last_reloaded_settings()` 的**同一份解析结果**安装设置快照
/// （不再二次读盘——否则 reload 之后用户又保存一次会出现 engine=A、
/// StatusContext=B 的分代）；`None` 时才走盘（首跑窗口）。
/// 返回值是**真实结果**：`Err` = 快照没换成新的一代，调用方据此**不**刷新
/// 宿主旁路缓存。
pub type PostReloadHook = Box<dyn Fn(Option<&Arc<SupervisorHandle>>) -> Result<(), String> + Send>;

/// **惰性** supervisor 来源：每次外部修改发生时**现取**当前句柄。
///
/// 为什么不是直接持 `Arc<SupervisorHandle>`：第一次运行（`live2d-ai.toml` 尚不存在）
/// 时槽位是空的——而用户正是在这个窗口里建配置、写 `.env`。以前干脆不装 watcher，
/// 于是这个窗口里改 `.env` 要等下次启动才生效，且没有任何提示（F-0002-01）。
/// 改成「装 watcher + 事件发生时现取」之后，槽位稍后被 PATCH 路径动态装配
/// （`SupervisorSlot::ensure_after_patch`）也能被同一条监听看见。
pub type SupervisorSource = Box<dyn Fn() -> Option<Arc<SupervisorHandle>> + Send + 'static>;

/// 监听计划：`notify` 只能监听目录，所以拆成「目录集合 + (目录, 文件名) 集合」。
///
/// 2026-11-19（0.7.0 P1.4）：配置目录与密钥目录可以不同，不再假设 `.env` 与
/// `live2d-ai.toml` 同目录。
#[derive(Debug, Clone, PartialEq, Eq)]
struct WatchPlan {
    /// 需要监听的目录（去重，按加入顺序）。
    dirs: Vec<PathBuf>,
    /// `(目录, 文件名)`：事件路径必须落在该目录且文件名命中才处理。
    targets: Vec<(PathBuf, std::ffi::OsString)>,
}

impl WatchPlan {
    /// 加入一个 `(目录, 文件名)`；同目录只监听一次，同目标不重复。
    fn push(&mut self, dir: PathBuf, name: std::ffi::OsString) {
        if !self.dirs.contains(&dir) {
            self.dirs.push(dir.clone());
        }
        let target = (dir, name);
        if !self.targets.contains(&target) {
            self.targets.push(target);
        }
    }
}

/// 相对路径没有非空父目录（如裸 `.env`）时用 `.`（= cwd）兜底。
fn non_empty_parent(path: &Path) -> Option<PathBuf> {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
}

/// 由配置路径 + 密钥文件路径算出监听计划（**纯函数**，可单测）。
///
/// 为什么不再硬编码「配置目录的 `.env`」：`.env` 的唯一真源是
/// [`live2d_ai_runtime::secrets::env_file_path`]（启动时按配置目录锚定，或
/// `LIVE2D_AI_ENV_FILE` 显式指定）。硬编码会在「配置在 HOME/APPDATA、密钥在
/// 别处」的组合下**监视错文件**——2026-11-19 真机观测到的「热重载读到旧值」
/// 正是这个分叉。
fn watch_plan(config_path: &Path, env_file: &Path) -> Result<WatchPlan, String> {
    let config_name = config_path
        .file_name()
        .ok_or_else(|| format!("配置文件无文件名: {}", config_path.display()))?
        .to_os_string();
    let config_dir = non_empty_parent(config_path)
        .ok_or_else(|| format!("配置文件无父目录: {}", config_path.display()))?;
    let env_name = env_file
        .file_name()
        .ok_or_else(|| format!("密钥文件无文件名: {}", env_file.display()))?
        .to_os_string();
    let env_dir = non_empty_parent(env_file).unwrap_or_else(|| PathBuf::from("."));

    let mut plan = WatchPlan {
        dirs: Vec::new(),
        targets: Vec::new(),
    };
    plan.push(config_dir, config_name);
    plan.push(env_dir, env_name);
    Ok(plan)
}

impl FileWatcher {
    /// 监听 `config_path` 与**密钥文件**（[`live2d_ai_runtime::secrets::env_file_path`]
    /// 的锚定路径）的外部修改，检测到变更时调用 `supervisor.reload()`。
    ///
    /// 密钥文件可能在**另一个目录**（配置在 HOME/APPDATA、`.env` 锚在别处），
    /// 所以内部按「目录集合 + (目录, 文件名)」监听，见 [`watch_plan`]。
    ///
    /// `debounce_ms`：防抖窗口（毫秒），避免编辑器一次保存触发多次 reload。
    /// `post_reload`：reload 成功后的快照刷新（返回真实结果）；
    /// `host_refresh`：快照刷新成功后刷新宿主旁路缓存（桌宠桥 ASR key）。
    /// 两者 `None` = 只 reload。
    pub fn watch_config(
        config_path: impl AsRef<Path>,
        supervisor: SupervisorSource,
        debounce_ms: u64,
        post_reload: Option<PostReloadHook>,
        host_refresh: Option<HostRefreshHook>,
    ) -> Result<Self, String> {
        let config_path = config_path.as_ref().to_path_buf();
        // **密钥文件路径不再猜「配置同目录」**（0.7.0 P1.4）：唯一真源是
        // `secrets::env_file_path()`——启动时已按 config_path 的目录锚定。
        let env_file = live2d_ai_runtime::secrets::env_file_path();
        // `LIVE2D_AI_ENV_FILE` 允许相对路径；notify 事件给的是绝对路径，不归一化
        // 会让过滤条件永远不命中（那样监听了也等于没监）。
        let env_file = match std::env::current_dir() {
            Ok(cwd) if !env_file.is_absolute() => cwd.join(&env_file),
            _ => env_file,
        };
        let plan = watch_plan(&config_path, &env_file)?;
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_flag_clone = stop_flag.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();

        let handle = std::thread::Builder::new()
            .name("config-file-watcher".into())
            .spawn(move || {
                Self::run(
                    plan,
                    supervisor,
                    stop_flag_clone,
                    debounce_ms,
                    post_reload,
                    host_refresh,
                );
                let _ = done_tx.send(());
            })
            .map_err(|e| format!("启动文件监听线程失败: {e}"))?;

        Ok(Self {
            stop_flag,
            handle: Some(handle),
            done_rx,
        })
    }

    fn run(
        plan: WatchPlan,
        supervisor: SupervisorSource,
        stop_flag: Arc<AtomicBool>,
        debounce_ms: u64,
        post_reload: Option<PostReloadHook>,
        host_refresh: Option<HostRefreshHook>,
    ) {
        let WatchPlan { dirs, targets } = plan;
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let targets_for_cb = targets;
        let mut watcher = match notify::recommended_watcher(move |res: Result<notify::Event, _>| {
            if let Ok(event) = res {
                // 过滤：只关心监听计划里的**那个目录下那个文件名**。只看文件名
                // 不行（不同目录可以有同名文件），只看目录也不行（同目录其它文件
                // 与热重载无关）。
                let hit = event.paths.iter().any(|p| {
                    let Some(name) = p.file_name() else {
                        return false;
                    };
                    let parent = p.parent();
                    targets_for_cb.iter().any(|(dir, target)| {
                        target.as_os_str() == name && parent == Some(dir.as_path())
                    })
                });
                if hit {
                    match event.kind {
                        notify::EventKind::Modify(_) | notify::EventKind::Create(_) => {
                            let _ = tx.send(());
                        }
                        _ => {}
                    }
                }
            }
        }) {
            Ok(w) => w,
            Err(e) => {
                tracing::error!(error = %e, "创建 notify watcher 失败");
                return;
            }
        };
        // notify 只能监听目录：计划里的每个目录各监听一次（同目录已去重）。
        for dir in &dirs {
            // 目录可能尚未创建（首跑 / 测试锚定到临时路径）：跳过该目录而不是
            // 让整条监听线程退出——另一个目录（配置或 .env）仍应被监听。
            if !dir.exists() {
                tracing::warn!(dir = %dir.display(), "监听目录不存在，跳过");
                continue;
            }
            if let Err(e) =
                notify::Watcher::watch(&mut watcher, dir, notify::RecursiveMode::NonRecursive)
            {
                tracing::error!(error = %e, dir = %dir.display(), "监听目录失败");
                return;
            }
        }

        let debounce = Duration::from_millis(debounce_ms);
        let mut dirty = false;
        // 已登记、尚未收口的请求（超时后按代次轮询，迟到成功也收口）。
        let mut in_flight: Option<(u64, Arc<SupervisorHandle>)> = None;
        loop {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            // 1) 迟到完成：代次已落定 → 按**本代**结果刷新快照 / 宿主缓存。
            if let Some((gen_id, sup)) = in_flight.take() {
                if sup.reload_completed_generation() >= gen_id {
                    if stop_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let outcome = sup.reload_outcome_for(gen_id).unwrap_or_else(|| {
                        Err("reload 已完成但结果已出保留窗（不可追溯）".to_string())
                    });
                    settle_change(
                        &sup,
                        &outcome,
                        post_reload.as_ref(),
                        host_refresh.as_ref(),
                        &stop_flag,
                    );
                } else {
                    in_flight = Some((gen_id, sup));
                }
            }
            // 2) 收事件（**不** try_recv 盲丢：等待/防抖期间的事件留在队列里，
            //    收口后作为 trailing dirty 触发下一轮，最终读取最新一代）。
            match rx.recv_timeout(POLL_INTERVAL) {
                Ok(()) => dirty = true,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
            // 3) 无在飞请求时才触发新的一轮（防抖期间的保存由本轮读取覆盖）。
            if dirty && in_flight.is_none() {
                dirty = false;
                debounce_wait(&stop_flag, debounce);
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                if let Some((gen_id, sup)) = start_change(
                    &supervisor,
                    post_reload.as_ref(),
                    host_refresh.as_ref(),
                    &stop_flag,
                ) {
                    in_flight = Some((gen_id, sup));
                }
            }
        }
        // Drop watcher 自动停止监听。
        drop(watcher);
    }
}

/// 防抖等待：分片 sleep，期间检查停止标志。**不读 channel**——期间到达的
/// 事件留在队列里，由下一轮循环作为 trailing dirty 处理。
fn debounce_wait(stop: &AtomicBool, total: Duration) {
    let step = Duration::from_millis(25);
    let mut left = total;
    while !left.is_zero() {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let slice = left.min(step);
        std::thread::sleep(slice);
        left -= slice;
    }
}

/// **宿主刷新钩子**：reload 成功**且**设置快照刷新成功后，刷新挂在 supervisor
/// 上的旁路缓存——目前是旧桌宠桥（`desk_pet::bridge::HOST` 缓存的 pet_say /
/// ASR key：用户手改 `.env` 换 key 后，宠物窗的语音识别必须立刻用新 key）。
/// 参数是事件发生时槽位里现取的 supervisor 句柄。
pub type HostRefreshHook = Box<dyn Fn(&Arc<SupervisorHandle>) + Send>;

/// 触发一次外部修改的 reload；返回 `Some((代次, 句柄))` = 结果超时、待收口。
///
/// - 槽位里有 supervisor → `reload_reported_gen(wait)`：拿到结果就当场编排
///   副作用；超时则把代次交回调用方轮询（[`settle_change`]）。
/// - **首跑窗口**（配置刚建、supervisor 还没装配）→ 只刷新快照（F-0002-01：
///   以前这种情况下 watcher 压根没装，改 `.env` 要等下次启动）。
fn start_change(
    supervisor: &SupervisorSource,
    post_reload: Option<&PostReloadHook>,
    host_refresh: Option<&HostRefreshHook>,
    stop: &AtomicBool,
) -> Option<(u64, Arc<SupervisorHandle>)> {
    start_change_with_timeout(
        supervisor,
        post_reload,
        host_refresh,
        stop,
        RELOAD_REPORT_TIMEOUT,
    )
}

/// [`start_change`] 的可注入等待版本（测试用 0ms 构造「超时 → 迟到完成」）。
fn start_change_with_timeout(
    supervisor: &SupervisorSource,
    post_reload: Option<&PostReloadHook>,
    host_refresh: Option<&HostRefreshHook>,
    stop: &AtomicBool,
    wait: Duration,
) -> Option<(u64, Arc<SupervisorHandle>)> {
    match supervisor() {
        Some(sup) => {
            tracing::info!("配置文件外部修改 detected，触发 supervisor reload（等待结果）");
            let (gen_id, outcome) = sup.reload_reported_gen(wait);
            // stop 之后**不得**再产生任何副作用（快照 / 桥 / 下一次 reload）。
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            match outcome {
                Some(outcome) => {
                    settle_change(&sup, &outcome, post_reload, host_refresh, stop);
                    None
                }
                None => {
                    tracing::warn!(
                        target: "web_api",
                        gen_id,
                        "reload 结果等待超时（supervisor 忙）：按代次继续轮询，迟到成功仍会收口"
                    );
                    Some((gen_id, sup))
                }
            }
        }
        None => {
            tracing::info!(
                "配置文件外部修改 detected，但当前没有 supervisor（首次配置窗口）——快照照常刷新，reload 待下次启动"
            );
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            if let Some(hook) = post_reload
                && let Err(e) = hook(None)
            {
                tracing::warn!(target: "web_api", error = %e,
                    "首跑窗口快照刷新失败（保留旧快照）");
            }
            None
        }
    }
}

/// 收口一次**已完成**的 reload：快照刷新成功才刷宿主旁路缓存（M1R4R 顺序契约）。
///
/// - `Ok(())`：`post_reload(true)` → 成功才 `host_refresh`；快照失败 = 这一代
///   没有完整生效，跳桥（返回的 `Err` 已由调用方记录）；
/// - `Err`：引擎保持旧配置 —— 快照也不换、桥不刷（三代同代）。
pub(crate) fn settle_change(
    sup: &Arc<SupervisorHandle>,
    outcome: &Result<(), String>,
    post_reload: Option<&PostReloadHook>,
    host_refresh: Option<&HostRefreshHook>,
    stop: &AtomicBool,
) {
    // stop 之后**不产生任何新副作用**（快照 / 桥）；已经开始的 post 钩子
    // 返回后同样不得再刷桥——否则 Drop 分离的线程会在停机后改宿主缓存。
    if stop.load(Ordering::Relaxed) {
        return;
    }
    match outcome {
        Ok(()) => {
            let snapshot = match post_reload {
                Some(hook) => hook(Some(sup)),
                None => Ok(()),
            };
            if stop.load(Ordering::Relaxed) {
                tracing::debug!(target: "web_api", "stop 后钩子返回：跳过宿主刷新");
                return;
            }
            match snapshot {
                Ok(()) => {
                    if let Some(hook) = host_refresh {
                        hook(sup);
                    }
                }
                Err(e) => {
                    tracing::warn!(target: "web_api", error = %e,
                        "reload 成功但设置快照刷新失败：跳过宿主旁路缓存刷新（保持旧的一代）");
                }
            }
        }
        Err(e) => {
            tracing::warn!(target: "web_api", error = %e,
                "reload 失败（引擎保持旧配置）：快照与宿主旁路缓存都不刷新");
        }
    }
}

impl Drop for FileWatcher {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        // 有上界等待：线程可能正卡在 reload 的 5s 等待或用户钩子里；2s 未退
        // 则分离（stop 之后的代码路径都不会再产生副作用）。
        match self.done_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(()) => {
                if let Some(h) = self.handle.take() {
                    let _ = h.join();
                }
            }
            Err(_) => {
                tracing::warn!(target: "web_api",
                    "file-watcher 未在 2s 内退出：线程分离（stop 后不再产生副作用）");
            }
        }
    }
}

#[cfg(test)]
#[path = "file_watcher_tests.rs"]
mod tests;
#[cfg(test)]
#[path = "file_watcher_tests_m1r4r.rs"]
mod tests_m1r4r;
