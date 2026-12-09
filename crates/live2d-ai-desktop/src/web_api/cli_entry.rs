//! Web API 控制平面的 CLI 入口（`--web [--http-port P]`，D2 接线，2026-08-28）。
//!
//! 拆分承载：`main.rs` 加 web 模式装配后逼近 500 行上限；本文件隔离
//! 「启动 server + 配置解析 + 退出码映射」逻辑，便于单测（不进 main 进程）。
//!
//! 关键不变量：
//! - **无 LLM/TTS 配置也可正常启动**（`AppSettings::default()`，端点返回
//!   `configured=false`、`has_api_key=false`，不退出码 1）；
//! - 监听仅 loopback（P0-3：127.0.0.1，不绑 0.0.0.0/::）；
//! - server 启动失败（端口占用 / 权限不足）→ 退出码 3（环境错误）。
//! - 配置文件存在 + 可解析 → 装配 supervisor（W2 任务：与 chat 模式共用
//!   装配逻辑）。**WS 广播器与 `ServerContext.broadcaster` 是同一实例**——
//!   `supervisor.emit` 闭包内捕获的 bc 与 WS 客户端订阅的 ctx.broadcaster
//!   **必须**是同一 Broadcaster，否则 WS 客户端永远收不到 AppEvent。
//! - 配置文件不存在 = 当作空配置（`AppSettings::default()`），端点正常响应。
//!   这与 `--chat` 不同（chat 启动时若配置不存在**会**报错）——web 模式是
//!   控制平面，缺失配置时前端的 `app/status` 自然标 `configured=false`。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use live2d_ai_core::ModelCapabilities;
use live2d_ai_mod_system::ModEventTopic;
use live2d_ai_runtime::{AppSettings, OpenAiClient};
use tracing::warn;

use crate::audio::AudioOutputFacade;
use crate::mod_registry::ModRegistry;
use crate::supervisor::{
    AudioCb, ModEventSink, SupervisorConfig, SupervisorHandle, spawn_supervisor,
    spawn_supervisor_with_audio,
};
use crate::web_api::ws;

pub(crate) use crate::web_api::config_watch::config_watch_post_reload;
use crate::web_api::{ServerContext, start_server};

/// 退出码：与 `main.rs` 契约保持一致（0 成功 / 1 错误 / 3 环境）。
pub const EXIT_OK: u8 = 0;
pub const EXIT_ERROR: u8 = 1;
pub const EXIT_ENVIRONMENT: u8 = 3;

/// Web 模式入口（返回 `u8` 退出码，便于 main.rs 直接喂给 `ExitCode::from`）。
///
/// **`dev_mode_cli`**：W7 任务 CLI 覆盖。`true` 时优先级最高（覆盖
/// `live2d-ai.toml` 的 `dev_mode` 字段）；`false` 时由 settings 文件决定
/// （settings 缺省 = `AppSettings::default().dev_mode = false`）。
pub fn run_web_mode(port: u16, dev_mode_cli: bool) -> u8 {
    println!("web: 启动 HTTP 控制平面，监听 127.0.0.1:{port}（loopback；D1 §2 P0-3）");

    // 2026-10-09：**只有真服务进程**允许「必须重启」时自重启（起一个同 argv 的
    // 替身再退出）。测试 / 库调用不 arm —— 否则 `current_exe()` 会拉起测试
    // 二进制自己（见 `web_api::restart` 头注）。
    crate::web_api::restart::arm();

    // 配置文件路径：复用 supervisor 装配时的逻辑（cwd 查找，缺失则默认）。
    let config_path = config_path_for_web();
    println!("web: 配置文件路径 {config_path}");

    // **`.env` 路径锚定（0.7.0 P1.4 收口）**：配置可能来自 exe 目录 / HOME /
    // APPDATA，而 `.env` 以前按 cwd 找——启动读、界面写、watcher 监视三处会
    // 各指一个文件（改完 key 不生效 / 热重载读到旧值，2026-11-19 真机观测）。
    // 这里在**确定 config_path 之后、refresh_from_disk 之前**锚一次：
    // `LIVE2D_AI_ENV_FILE` 显式指定时尊重它（不锚），否则用配置同目录的 `.env`。
    if let Some(env_file) = live2d_ai_runtime::secrets::env_anchor_for_config(
        std::path::Path::new(&config_path),
        std::env::var_os("LIVE2D_AI_ENV_FILE"),
    ) {
        match live2d_ai_runtime::secrets::anchor_env_file(&env_file) {
            Ok(()) => println!("web: .env 密钥文件锚定 {}", env_file.display()),
            Err(e) => eprintln!("[warn] 锚定 .env 失败（退回 cwd 口径）: {e}"),
        }
    }

    // **密钥真源在启动时读一次**（rc.2 2026-09-12）：`.env` 快照 > 进程环境。
    // 只报键数量，**不报键名也不报值**（键名会出现在日志里，属于不必要的暴露）。
    match live2d_ai_runtime::secrets::refresh_from_disk() {
        Ok(n) => println!(
            "web: 密钥真源已载入（{}，{n} 个键；`.env` > 进程环境）",
            live2d_ai_runtime::secrets::env_file_path().display()
        ),
        Err(e) => eprintln!("[warn] 读取 .env 失败（沿用进程环境）: {e}"),
    }

    // 读取配置（缺失 = 默认）。
    let settings = if std::path::Path::new(&config_path).is_file() {
        match AppSettings::load_from_path(&config_path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[error] 加载配置失败: {e}");
                return EXIT_ERROR;
            }
        }
    } else {
        println!("web: 配置文件不存在，使用 AppSettings::default()（端点会标 configured=false）");
        AppSettings::default()
    };

    // S6（2026-11-25）：原来这里把 `[asr]` 钥匙解析成 `asr_key_for_pet` 交给
    // 桌面窗。现在桌宠是普通 Mod，它拿的是 `ModSpeechRecognizer` 能力句柄
    // （见下方 `ModServices.with_speech(...)`），密钥明文**不再出宿主**。
    // 因此这个变量已删除——少一个能泄漏密钥的中间站。

    // W7：dev_mode 优先级 = CLI flag > settings 文件 > 默认 false。
    // 用 `Option<bool>` 透传到 `StatusContext::new`：CLI 为 true 时强制覆盖；
    // CLI 为 false 时仍走 settings 派生（保留 PATCH 切 false 的能力）。
    let dev_mode_override = if dev_mode_cli { Some(true) } else { None };
    let effective_dev_mode = dev_mode_override.unwrap_or(settings.dev_mode);
    if effective_dev_mode {
        println!("web: dev_mode=ON（日志端点 /api/v1/logs* 已开放）");
    } else if dev_mode_cli {
        // CLI 显式 false → 与 settings 派生保持一致；此处仅说明行为。
        println!("web: dev_mode=OFF（CLI 未覆盖，走 settings）");
    } else {
        println!("web: dev_mode=OFF（默认关闭；可用 PATCH /api/v1/settings 打开）");
    }

    // 1) 构造 ServerContext（内部自带空 Broadcaster；后续若装配 supervisor，
    //    会**替换**为 emit 闭包用的同一实例——保证 WS 客户端与 supervisor
    //    共享订阅者集合）。
    let mut ctx = ServerContext::new(settings, config_path.clone(), dev_mode_override);

    // desk-pet 拆分 M1（2026-11-21）：通用前端宿主能力的全局三件套。
    // - readiness：bind 成功后由 `start_server` 发布端口（UI 线程等它开窗）；
    // - frontend hub：supervisor emit 投影发布 → 前端 Mod 订阅（两条装配
    //   路径共享 ctx 上的同一个 hub）；
    // - own-config writer：`mods.json` 的宿主单写者（registry 句柄装配后补齐）。
    let (readiness, readiness_signal) = live2d_ai_mod_system::readiness_channel();
    ctx = ctx.with_readiness_signal(readiness_signal);
    ctx = ctx.with_frontend_events_hub(std::sync::Arc::new(
        live2d_ai_mod_system::FrontendEventHub::new(),
    ));
    let own_config_writer = crate::mod_registry::OwnConfigWriter::spawn();
    // M1R：装成进程级全局单写者——旧 desk_pet 右键菜单 / 换肤的保存路径
    //（manifest::save_config / save_skin）从此入队本 writer，不再直写
    // mods.json（消灭第二个写者）。
    crate::mod_registry::install_global(std::sync::Arc::clone(&own_config_writer));

    // 2) 装配 supervisor（仅当配置文件存在且可解析）。
    //    **先于 ModRegistry 启动**：registry 需把 supervisor 作为 HostChannels
    //    回路注入；supervisor 持 Arc 副本供 HostChannels 闭包捕获。
    //
    //    **Mod 事件桥（d2）**：supervisor 在 turn 生命周期点 emit `ModEventTopic`，
    //    但 registry 在此刻尚未装配（下步才建）。用晚绑定 holder
    //    `mod_bridge: Arc<Mutex<Option<dyn Fn>>>`——supervisor 捕获该 holder 的
    //    转发闭包（此时为 no-op/待注入），registry 建好后（步骤 3 末尾）把真实
    //    路由到 `dispatch_event` 的闭包**安装**进去。动态装配路径
    //    （`supervisor_slot::ensure_after_patch`）另走直接捕获 `ctx.mod_registry`。
    let mod_bridge: Arc<std::sync::Mutex<Option<ModEventSink>>> =
        Arc::new(std::sync::Mutex::new(None));
    let mod_events_for_supervisor: Option<ModEventSink> = {
        let bridge = mod_bridge.clone();
        Some(Arc::new(
            move |t: ModEventTopic, p: &str, s: Option<&str>| {
                if let Some(f) = bridge.lock().ok().and_then(|g| g.clone()) {
                    f(t, p, s);
                }
            },
        ))
    };
    let supervisor_opt = if std::path::Path::new(&config_path).is_file() {
        // 把 ctx.broadcaster 借给 supervisor emit 闭包（避免双 Broadcaster）。
        // 思考闸门从设置快照实时读（PATCH / file_watcher 都会刷新它）。
        let status_for_reasoning = ctx.status_ctx.clone();
        let reasoning_gate: ReasoningGate = Arc::new(move || {
            status_for_reasoning
                .settings_snapshot()
                .llm
                .effective_show_reasoning()
        });
        match build_web_supervisor(
            &config_path,
            ctx.broadcaster.clone(),
            mod_events_for_supervisor,
            reasoning_gate,
            // M1：启动路径与动态装配路径共享同一个前端事件 hub / 播放闸门。
            std::sync::Arc::clone(&ctx.frontend_events_hub),
            std::sync::Arc::clone(&ctx.playback_gate),
            Arc::clone(&ctx.native_volume),
        ) {
            // M1：supervisor 与它的 Playback 读数一起返回（后者装进
            // `ctx.playback_source`，HostChannels 的 playback 能力从它现取）。
            Ok((handle, playback)) => {
                println!("web: supervisor 已启动（详见日志）");
                // P1WS-1：先**包成 Arc** 再注入到 StatusContext（`Arc` 是
                // SupervisorHandle 内部已持有的等价物；这里 clone Arc 即可
                // 让读源闭包独立于 ctx 生命周期）。然后再 `with_supervisor`
                // 把同一 Arc 放到 `supervisor_slot`（D-P0C 槽位）；退出时
                // `take_supervisor_for_reclaim` 取回。
                let handle_for_epoch = std::sync::Arc::clone(&handle);
                ctx.status_ctx
                    .set_epoch_source(Box::new(move || handle_for_epoch.current_epoch()));
                // 2026-09-22：表演层计数读源——`GET /api/v1/app/status` 的
                // `performance` 块从这里拿「成功几轮 / 回退几轮 / 最近原因码」。
                let handle_for_perf = std::sync::Arc::clone(&handle);
                ctx.status_ctx
                    .set_performance_source(Box::new(move || handle_for_perf.performance_stats()));
                ctx = ctx.with_supervisor(handle.clone());
                // M1R：Playback 读数进晚绑定持有者（晚于 with_supervisor 无妨：
                // 持有者与槽位都是 Arc 共享，闭包现取）。
                ctx.playback_source.set(playback);
                Some(std::sync::Arc::clone(
                    ctx.try_get_supervisor().as_ref().expect("just set"),
                ))
            }
            Err(e) => {
                // 配置不完整 / base_url 缺失 / 解析失败 → 不阻断 web 启动，
                // 但 `/api/v1/chat` 会回 503。错误可见给运维。
                eprintln!("[warn] web supervisor 装配失败，chat 端点将回 503: {e}");
                warn!(error = %e, "web supervisor 装配失败");
                None
            }
        }
    } else {
        println!("web: 无配置文件，跳过 supervisor 装配（纯控制平面）");
        None
    };

    // S6（2026-11-25）：原来这里有 3 处 `crate::desk_pet::bridge::*` 注入
    //（say 出口、ASR 密钥、前端事件 hub）。全部删除——
    //
    // 桌宠现在是普通 Mod，它要的能力**经 `HostChannels` 晚绑定注入**（见下方
    // `web_host_channels` 与其下的 `ModServices.with_*` 七项）。这带来两个
    // 实质区别，不是单纯搬家：
    //
    // 1. **密钥不再经过宿主的一个专用变量**：以前 `asr_key_for_pet` 把明文
    //    解析出来传给桌面窗；现在宿主只注入 `ModSpeechRecognizer` 这个能力
    //    闭包，密钥留在它的实现里，Mod 侧问的是「能用吗」而不是「密钥是什么」。
    // 2. **晚绑定语义免费获得**：PATCH 动态装配 supervisor 后，Mod 下次取能力
    //    就拿到新句柄（`HostChannels` 现取），不必再为窗单独维护一套重装路径。

    // 3) 装配 ModRegistry（节点 E5，2026-08-30）：用静态编译的
    //    AVAILABLE_MOD_FACTORIES + manifest 配置；start_all() 启动 enabled Mod。
    //
    //    **M1R：HostChannels 一律晚绑定**（见 [`web_host_channels`]）——
    //    say / reload / session_prompts 经 supervisor 槽位现取当前句柄，
    //    playback 经 `ctx.playback_source` 持有者。这样「无配置启动 →
    //    PATCH 动态装配 supervisor」之后，Mod 拿到的就是**新** supervisor 的
    //    完整能力，而不是启动时静态捕获的半套（或干脆没有的那套）。
    //    **动作不在其中**（2026-09-12，rc.2）：`ActionRequest → core` 那条线已整体
    //    删除，动作在产品路径上不存在（core-chain-baseline.md §3.3）。
    if supervisor_opt.is_none() {
        println!("web: 无 supervisor，HostChannels 走晚绑定（PATCH 动态装配后 Mod 能力自动补齐）");
    }
    let registry = ModRegistry::new(crate::AVAILABLE_MOD_FACTORIES, &mods_manifest_for_web())
        .with_host_channels(web_host_channels(
            &ctx,
            &config_path,
            &readiness,
            &own_config_writer,
        ))
        // rc.4 M1：注入 manifest 路径，enable/disable/config 原子写回。
        .with_manifest_path(mods_path_for_web());
    let mut registry = registry;
    registry.start_all();
    println!(
        "web: ModRegistry 已装配 + 启动（注册 {} 个 Mod）",
        crate::AVAILABLE_MOD_FACTORIES.len()
    );
    ctx = ctx.with_mod_registry(registry);

    // M1：Own Config Writer 的 registry 句柄补齐——writer 线程在 spawn 时已
    // 起来（submit 可先入队），registry 装配完成后它才开始真正合并 + 落盘。
    own_config_writer.attach(std::sync::Arc::clone(&ctx.mod_registry));

    // S6（2026-11-29）：协议 2 宿主能力装配——playback / speech / 模型目录 /
    // own_config（动态 id 走 submit_runtime + 账本终态）/ session.say / 原生会话。
    // 缺省（单测 / 纯控制平面）不装 = 协议能力一律 capability_unavailable，
    // 不假装成功；装在这里是因为 config 能力要等 registry 装配完成（mods.json）。
    crate::web_api::mod_runtime::install_web_capabilities(&ctx, &own_config_writer, &readiness);

    // **Mod 事件桥（d2）**：registry 已装配（`ctx.mod_registry`），把真实路由
    // 到 `dispatch_event` 的闭包安装进晚绑定 holder——supervisor 从此 emit 的
    // `ModEventTopic` 都会经 `dispatch_event`（有界 channel，失败隔离）投递到
    // Mod worker。只安装一次（startup 装配）；无 supervisor 时 skip。
    if supervisor_opt.is_some() {
        // sink 由 `mod_registry::mod_event_sink` 统一提供：`TurnPrompt` 同步
        // 投递（等 worker 回执），其余话题非阻塞。这样「记忆/人设同轮生效」的
        // 时序只写在**一处**，启动路径与 `supervisor_slot` 动态装配路径不会再分叉。
        if let Ok(mut guard) = mod_bridge.lock() {
            *guard = Some(crate::mod_registry::mod_event_sink(
                ctx.mod_registry.clone(),
            ));
        }
    }

    // 配置文件热重载文件监听器（2026-08-31）：监听 `live2d-ai.toml` **与同目录
    // `.env`** 的外部修改，检测到变更后触发 supervisor reload。仅在 supervisor
    // 已装配时启用。
    //
    // 2026-09-11：reload 之后**还要刷新设置快照**（`post_reload`）。只 reload
    // client 会让「界面显示的值」与「磁盘上的值」静默分叉——用户手改提示词后
    // 界面上看到的还是旧值，而且下一次界面「保存」会把旧快照整份写回、
    // 把手改的内容覆盖掉（实测复现）。
    //
    // 2026-09-12（rc.2）：`.env` 也在监视集里——密钥真源被手改后必须生效，
    // 否则「改完 key 还是 401」会以另一种形式回来。所以钩子里**同时**刷新密钥快照。
    // F-0002-01（2026-10-06）：**无条件安装**。以前只在 supervisor 装配成功时才装，
    // 于是「第一次运行（live2d-ai.toml 尚不存在）」这个窗口里改 `.env` 要等下次启动
    // 才生效，而且没有任何提示——可首跑窗口正是用户建配置、写 key 的那一步。
    // 现在 watcher **惰性**从槽位现取 supervisor：首跑时槽位为空 → 只刷新快照；
    // 之后经 PATCH 动态装配（SupervisorSlot::ensure_after_patch）也能被同一条监听看见。
    let file_watcher = {
        let ctx_for_watch = ctx.clone();
        let supervisor_source: crate::web_api::file_watcher::SupervisorSource =
            Box::new(move || ctx_for_watch.try_get_supervisor());
        // 副作用抽成可测函数（见 config_watch_post_reload）：坏 toml + 无
        // supervisor 时它补发既有 error 帧（S-007），有 supervisor 时只留日志。
        let post_reload = config_watch_post_reload(
            Arc::clone(&ctx.status_ctx),
            config_path.clone(),
            ctx.broadcaster.clone(),
        );
        // M1R3：外部修改触发的 reload 成功路径上，同步刷新旧桌宠桥缓存的
        // pet_say / ASR key（与 PATCH 两条路径共用 refresh_pet_host）。
        let host_refresh = crate::web_api::supervisor_slot::host_refresh_hook(&ctx.status_ctx);
        match crate::web_api::file_watcher::FileWatcher::watch_config(
            &config_path,
            supervisor_source,
            500, // 500ms 防抖
            Some(post_reload),
            Some(host_refresh),
        ) {
            Ok(w) => {
                println!(
                    "web: 配置文件热重载监听已启用（{config_path} + {}）",
                    live2d_ai_runtime::secrets::env_file_path().display()
                );
                Some(w)
            }
            Err(e) => {
                eprintln!("[warn] 配置文件热重载监听启用失败: {e}");
                None
            }
        }
    };

    match start_server(ctx.clone(), port) {
        Ok(addr) => {
            println!("web: server 退出（{addr:?}）");
            // M1R4R-5：先置位共享停止状态（queued follow-up 在安装/刷 HOST
            // 前检查它），再停 watcher，最后回收 supervisor。
            ctx.begin_shutdown();
            // M1R4R：**先停并 join watcher，再回收 supervisor**——否则 watcher
            // 可能正卡在 reload 等待里，回收后还会对已停的引擎产生副作用。
            drop(file_watcher);
            // 退出后回收 supervisor（**D-P0C 优先**用 `take_supervisor_for_reclaim`
            // 拿回槽位；外部 `supervisor_opt` 仍持 Arc（cli_entry 局部变量）作
            // 兜底——若槽位已被别处 take 走（如未来动态替换路径），走兜底）。
            if let Some(slot_handle) = ctx.take_supervisor_for_reclaim() {
                reclaim_supervisor(slot_handle);
                println!("web: supervisor 已 join（来自槽位）");
            } else if let Some(sup) = supervisor_opt {
                reclaim_supervisor(sup);
                println!("web: supervisor 已 join（来自局部）");
            }
            EXIT_OK
        }
        Err(e) => {
            eprintln!("[environment] 启动 HTTP server 失败: {e}");
            eprintln!("[environment] 提示：检查端口 {port} 是否被占用 / 当前用户是否有监听权限。");
            // 0.4.7 rc.1（W8）：双击时 stderr 随黑窗一起消失——把失败详情交给
            // failure_dialog，退出前由 MessageBoxW 展示（仅 Windows 交互双击）。
            crate::failure_dialog::record_failure(format!(
                "启动 HTTP server 失败：{e}（端口 {port}）"
            ));
            EXIT_ENVIRONMENT
        }
    }
}

/// 装配 web 模式 supervisor（与 `backend/chat.rs` 同源的最小子集）。
///
/// `broadcaster` 必须**与 `ServerContext.broadcaster` 是同一实例**——emit
/// 闭包内捕获它的 clone；WS 客户端订阅的也是它。`audio` 默认 dry-run（web
/// 模式无 winit 事件循环；纯播放意义不大），有设备时仍可启用 cpal 流。
///
/// D-P0C：标记 `pub(crate)` 让 `mod.rs::ServerContext::ensure_supervisor_after_patch`
/// 在 PATCH 200 路径上复用本函数（首次配置闭环：从无配置启动 → PATCH 保存
/// → 动态装配 → 立即可对话）。返回 `Result<Arc<SupervisorHandle>, String>`
/// 失败时 caller 决定如何回报（dispatch → `RestartRequired`，cli_entry 启动
/// 路径 → eprintln + 槽位保持空）。
///
/// `mod_events`：host→Mod 事件桥回调（`SupervisorConfig.mod_events`）。调用方
/// 需传入能在 ModRegistry 装配后路由到 `dispatch_event` 的闭包；启动路径用
/// 晚绑定 holder（registry 后建），动态路径直接捕获 `ctx.mod_registry`。
/// 「要不要把思考投影成 WS 帧」的**实时**读源（`llm.show_reasoning`）。
///
/// desk-pet 拆分 M1（2026-11-21）：新增两个入参与一个出参——
/// - `frontend_events`：与 emit 闭包共享的 hub（`AppEvent` → 前端事件投影
///   在 emit 里发布；两条装配路径传**同一个** ctx 上的 hub）；
/// - `playback_gate`：browser 音频单源时的播放忙闸门（Playback 能力读源）；
/// - 返回 `(handle, ModPlayback)`：播放快照读数随 supervisor 一起产出，
///   启动路径注入 HostChannels；动态路径丢弃（它没有 channels 可注入）。
///
/// 传闭包而不是 bool：这个开关必须**热生效**——用户在设置面板勾一下就该
/// 立刻有/没有思考帧，而不是等到重启。读源是 `StatusContext` 的配置快照，
/// 它已经被「PATCH 写盘」与「file_watcher 外部手改」两条路径刷新（见
/// `StatusContext::refresh_from_disk`）。
pub(crate) type ReasoningGate = Arc<dyn Fn() -> bool + Send + Sync>;

/// M1R（desk-pet 拆分）：web 模式的 HostChannels——**全部回路晚绑定**。
///
/// 为什么必须是晚绑定：HostChannels 在 ModRegistry 构造时注入并被
/// `make_services` 打包进 `ModServices`，但 supervisor 可能**晚于** registry
/// 存在（无配置启动 → PATCH 动态装配）。旧实现把 say / session_prompts /
/// playback 在启动时静态捕获：
/// - 无 supervisor 启动 → registry 根本没有 HostChannels；
/// - PATCH 动态装配成功 → supervisor 建了，Mod 却还拿着旧的（或没有的）通道。
///
/// 现在三条回路都经「现取」间接层：
/// - `say` → supervisor 槽位（无 supervisor / 空·空白文本 = `false`，真实受理）；
/// - `apply_settings` → 写盘逻辑不变，reload 从槽位现取（无 supervisor 时
///   只写盘；后续 PATCH 动态装配自然读到新配置）；
/// - `session_prompts` → [`SupervisorSlot::mod_session_prompts`]（逐方法现取）；
/// - `playback` → `ctx.playback_source` 持有者（启动 / 动态装配成功后 set）。
///
/// 抽成独立函数是为了可单测（`tests_host_channels.rs`）：不跑整个 web 模式
/// 就能证明「空槽位拒绝 → 装配后打通」的时序。
pub(crate) fn web_host_channels(
    ctx: &ServerContext,
    config_path: &str,
    readiness: &live2d_ai_mod_system::HostReadiness,
    own_config_writer: &std::sync::Arc<crate::mod_registry::OwnConfigWriter>,
) -> crate::mod_registry::HostChannels {
    // say：晚绑定槽位。空 / 纯白白的拒绝在 supervisor.say 里也有（双保险：
    // 本层拒绝保证「没进通道」，supervisor 层拒绝保证「绕过本层的调用方」）。
    let say_slot = ctx.supervisor_slot.clone();
    // apply_settings 的 reload 侧同样晚绑定。
    let reload_slot = ctx.supervisor_slot.clone();
    let cfg_path_for_settings = config_path.to_string();
    crate::mod_registry::HostChannels {
        say: Arc::new(move |t: String| {
            if t.trim().is_empty() {
                return false;
            }
            say_slot.try_get().is_some_and(|s| s.say(t))
        }),
        // P0-4 真实闭环（rc.4 M4）+ M1R 晚绑定 reload：写盘内核不变，
        // `supervisor.reload()` 改为从槽位现取——无 supervisor（纯控制平面）
        // 时写盘照常，reload 缺席（PATCH 动态装配路径由 ensure_after_patch 补）。
        apply_settings: Arc::new(move |patch_json: serde_json::Value| {
            use live2d_ai_runtime::AppSettings;
            use live2d_ai_runtime::settings::patch::SettingsPatch;
            let patch: SettingsPatch = match serde_json::from_value(patch_json) {
                Ok(p) => p,
                Err(e) => {
                    tracing::error!(target: "mod", "apply_settings patch 反序列化失败: {e}");
                    return false;
                }
            };
            let current = match AppSettings::load_from_path(&cfg_path_for_settings) {
                Ok(s) => s,
                Err(e) => {
                    tracing::error!(target: "mod", "apply_settings 读取当前配置失败: {e}");
                    return false;
                }
            };
            let (next, outcome) =
                match live2d_ai_runtime::settings::patch::apply_patch(&current, &patch) {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::error!(target: "mod", "apply_settings apply_patch 失败: {e}");
                        return false;
                    }
                };
            if !matches!(
                outcome,
                live2d_ai_runtime::settings::patch::PatchOutcome::Updated
            ) {
                tracing::info!(target: "mod", "apply_settings 无变更，跳过写盘");
                if let Some(sup) = reload_slot.try_get() {
                    sup.reload();
                }
                return true;
            }
            let toml_text = match next
                .to_toml_string_merging(std::path::Path::new(&cfg_path_for_settings))
            {
                Ok(t) => t,
                Err(e) => {
                    tracing::error!(target: "mod", "apply_settings 合并现有配置失败（拒绝覆盖）: {e}");
                    return false;
                }
            };
            let target = std::path::Path::new(&cfg_path_for_settings);
            if let Some(parent) = target.parent()
                && !parent.as_os_str().is_empty()
                && let Err(e) = std::fs::create_dir_all(parent)
            {
                tracing::error!(target: "mod", "apply_settings create_dir_all 失败: {e}");
                return false;
            }
            let tmp = match live2d_ai_runtime::settings::patch::plan_atomic_write(
                target, &toml_text,
            ) {
                Ok(t) => t,
                Err(e) => {
                    tracing::error!(target: "mod", "apply_settings plan_atomic_write 失败: {e}");
                    return false;
                }
            };
            if let Err(e) = std::fs::rename(&tmp, target) {
                let _ = std::fs::remove_file(&tmp);
                tracing::error!(target: "mod", "apply_settings rename 失败: {e}");
                return false;
            }
            tracing::info!(target: "mod", "apply_settings 写盘成功，触发 supervisor.reload()");
            if let Some(sup) = reload_slot.try_get() {
                sup.reload();
            }
            true
        }),
        config_path: config_path.to_string(),
        // L1 基座（M1R 晚绑定）：逐方法现取当前 supervisor 的会话作用域表。
        session_prompts: ctx.supervisor_slot.mod_session_prompts(),
        // P1-3：Mod 产出的按句 cue → 与 WS 客户端订阅的同一个 broadcaster。
        cues: {
            let bc = ctx.broadcaster.clone();
            Arc::new(move |cue: serde_json::Value| {
                bc.broadcast(&ws::action_cue_frame(&cue));
                true
            })
        },
        // rc.4 M5：脱敏设置读取（与 GET/PATCH /api/v1/settings 同一强口径）。
        read_settings: {
            let path_for_read = config_path.to_string();
            Arc::new(move || {
                let Ok(s) = live2d_ai_runtime::AppSettings::load_from_path(&path_for_read) else {
                    return serde_json::json!({});
                };
                serde_json::to_value(
                    live2d_ai_runtime::settings::view::settings_to_view_with_keys(
                        &s,
                        &live2d_ai_runtime::secrets::lookup,
                    ),
                )
                .unwrap_or_else(|_| serde_json::json!({}))
            })
        },
        // ---------------- M1/M1R：通用前端宿主能力 ----------------
        readiness: readiness.clone(),
        frontend_events: live2d_ai_mod_system::FrontendEvents::new(Arc::clone(
            &ctx.frontend_events_hub,
        )),
        playback: ctx.playback_source.capability(),
        speech: crate::web_api::mod_capabilities::speech_recognizer(Arc::clone(&ctx.status_ctx)),
        model_catalog: crate::web_api::mod_capabilities::model_catalog(),
        own_config: std::sync::Arc::clone(own_config_writer),
        app_launcher: crate::web_api::mod_capabilities::app_launcher(readiness.clone()),
    }
}

pub(crate) fn build_web_supervisor(
    config_path: &str,
    broadcaster: ws::Broadcaster,
    mod_events: Option<ModEventSink>,
    show_reasoning: ReasoningGate,
    frontend_events: std::sync::Arc<live2d_ai_mod_system::FrontendEventHub>,
    playback_gate: std::sync::Arc<crate::web_api::playback_gate::PlaybackGate>,
    native_volume: Arc<crate::audio::native_volume::NativeVolume>,
) -> Result<(Arc<SupervisorHandle>, live2d_ai_mod_system::ModPlayback), String> {
    let path = PathBuf::from(config_path);
    let settings =
        AppSettings::load_from_path(&path).map_err(|e| format!("读取/解析配置失败: {e}"))?;
    let resolved = settings
        .resolve_with(live2d_ai_runtime::secrets::lookup)
        .map_err(|e| format!("配置解析失败（URL/环境变量名）: {e}"))?;
    let client = OpenAiClient::new(resolved.llm.clone(), resolved.tts.clone())
        .map_err(|e| format!("构建 LLM/TTS 客户端失败: {e}"))?;
    // **音频单源（2026-09-10 点火轮）**：默认「仅浏览器出声」——服务端不开 cpal，
    // PCM 经 WS 广播给 Flutter Web（浏览器播放 + 浏览器侧真实 RMS 驱动口型）。
    // `LIVE2D_AI_WEB_AUDIO=server` 退回旧行为（服务端 cpal 播放；届时默认关 WS 音频）。
    let server_audio = std::env::var("LIVE2D_AI_WEB_AUDIO").as_deref() == Ok("server");
    let force_unmute = std::env::var("LIVE2D_AI_UNMUTE_AUDIO").as_deref() == Ok("1");
    let force_mute = std::env::var("LIVE2D_AI_MUTE_AUDIO").as_deref() == Ok("1");
    let muted = ws::resolve_muted(force_unmute, force_mute);
    if force_unmute && force_mute {
        println!("web: 同时设置了 LIVE2D_AI_UNMUTE_AUDIO 与 LIVE2D_AI_MUTE_AUDIO，按出声处理");
    }

    // M1：Playback 能力读数随音频单源一起决定——server：cpal 环 + 真实 RMS；
    // browser：忙闸门 + `None` 电平（服务端无真实输出）；声卡失败：静音读数。
    let playback: live2d_ai_mod_system::ModPlayback;
    let audio: Option<Box<dyn crate::audio::PcmProducer>> = if server_audio {
        native_volume.set_device(false, muted);
        match AudioOutputFacade::open_default(
            resolved.tts.spec,
            Duration::from_millis(200),
            Arc::clone(&native_volume),
        ) {
            Ok(facade) => {
                // S6：`desk_pet::bridge::install_mouth_snapshot` 已删除。
                // 快照现在只喂通用的 `ModPlayback` 能力——任何 Mod 都能读，
                // 而不是只有桌宠能从宿主的一个专用全局变量里摸到。
                let snapshot = facade.mouth_snapshot();
                playback = crate::web_api::mod_capabilities::playback_from_mouth_snapshot(snapshot);
                println!("[web] LIVE2D_AI_WEB_AUDIO=server —— 服务端 cpal 输出已开启");
                Some(Box::new(facade))
            }
            Err(e) => {
                playback = crate::web_api::mod_capabilities::playback_silent();
                warn!("web audio 打开失败（按 dry-run 继续）: {e}");
                None
            }
        }
    } else {
        playback = crate::web_api::mod_capabilities::playback_from_browser_gate(playback_gate);
        println!(
            "[web] 音频单源=browser —— 服务端不开 cpal；PCM 经 WS 交给浏览器播放，口型由浏览器 RMS 驱动"
        );
        None
    };

    // emit 闭包：捕获 broadcaster 的 clone（与 ctx.broadcaster 同一实例）。
    let emit_bc = broadcaster;
    // **输出静音（2026-09-10 用户裁决）**：**默认出声**。
    //
    // 静音仍然在**服务端**强制（而不是客户端）：客户端静音绕不过 Service Worker
    // 缓存的旧前端、遗留的 JS 前端 `/`、以及任何第三方客户端。所以它保留为一个
    // 显式开关，而不是被删掉：
    //   - 都不设（默认）：出声。
    //   - `LIVE2D_AI_MUTE_AUDIO=1`：强制静音——**跑测试 / 无人值守时用**，
    //     保证任何客户端都发不出声音，不打扰用户。
    //   - `LIVE2D_AI_UNMUTE_AUDIO=1`：显式出声。保留的旧开关，**优先级最高**，
    //     免得旧脚本/旧文档因为默认值翻转而反直觉地变成静音。
    emit_bc.set_muted(muted);
    // 回读实际生效值（而不是复用入参）：确认 set/get 这条链路是通的。
    if emit_bc.is_muted() {
        println!(
            "web: 输出静音=ON（LIVE2D_AI_MUTE_AUDIO=1：设备输出和 WS PCM 静音）\
             ——不出声，口型照常"
        );
    } else {
        println!(
            "web: 输出静音=OFF——默认出声（浏览器播放）；\
             跑测试/静默运行请设 LIVE2D_AI_MUTE_AUDIO=1"
        );
    }
    // 两个 emit 闭包（有/无 cpal 声卡）各持一份 clone。
    let show_reasoning_for_emit = show_reasoning.clone();
    let show_reasoning_for_emit2 = show_reasoning;
    let output_for_emit = Arc::clone(&native_volume);
    let last_audio_error_epoch = std::sync::atomic::AtomicU64::new(u64::MAX);
    // M1R：前端事件 hub + 身份态也各持一份 clone。发布走
    // `publish_frontend_event`（UserLine 锚定 turn/session，同轮事件补齐身份；
    // emit 闭包与 supervisor 同线程，身份态无竞态）。
    let frontend_events_for_emit = std::sync::Arc::clone(&frontend_events);
    let frontend_identity_for_emit =
        std::sync::Mutex::new(crate::supervisor::FrontendIdentity::default());
    let frontend_events_for_emit2 = frontend_events;
    let frontend_identity_for_emit2 =
        std::sync::Mutex::new(crate::supervisor::FrontendIdentity::default());
    let handle = Arc::new({
        // WS 音频广播（F6-T2）：browser 模式下它是出声的**唯一路径**，默认开；
        // server 模式下需显式 `LIVE2D_AI_WS_AUDIO=1` 才额外广播（旧行为，二者都响）。
        let ws_audio_on =
            !server_audio || std::env::var("LIVE2D_AI_WS_AUDIO").as_deref() == Ok("1");
        if ws_audio_on {
            println!("web: WS 音频广播已开启（browser 播放 / 口型驱动）");
            let bc = emit_bc.clone();
            let audio_cb: Arc<AudioCb> = Arc::new(
                move |epoch: u64,
                      samples: &[f32],
                      spec: live2d_ai_runtime::AudioSpec,
                      sentence_seq: u64,
                      first_chunk: bool,
                      final_chunk: bool| {
                    // f32 ∈ [-1,1] → s16le 字节（crate::audio::f32_to_i16），
                    // 交给 ws::Broadcaster::broadcast_audio_frames（内部切片 + base64）。
                    let i16s: Vec<i16> = samples
                        .iter()
                        .map(|&s| crate::audio::f32_to_i16(s))
                        .collect();
                    let bytes: Vec<u8> = i16s.iter().flat_map(|v| v.to_le_bytes()).collect();
                    // 句子边界一并下传：WS 的 start/end 要按句给（不是按 epoch）。
                    bc.broadcast_audio_frames(
                        epoch,
                        &bytes,
                        spec.sample_rate(),
                        sentence_seq,
                        first_chunk,
                        final_chunk,
                    );
                },
            );
            spawn_supervisor_with_audio(
                SupervisorConfig {
                    client,
                    conversation: resolved.conversation,
                    capabilities: ModelCapabilities::all(),
                    audio,
                    config_path: Some(path.to_string_lossy().into_owned()),
                    mod_events: mod_events.clone(),
                },
                move |ev| {
                    // M1R：前端事件投影发布（先于 WS 闸门——前端通道只投影五类
                    // 对话事实，与「思考帧是否下发」的开关正交）。
                    crate::supervisor::publish_frontend_event(
                        &frontend_events_for_emit,
                        &ev,
                        &frontend_identity_for_emit,
                    );
                    // **思考闸门**：`llm.show_reasoning=false`（缺省）时思考帧
                    // 不下发（正文/音频/状态/错误不受影响）。
                    if !ws::should_broadcast(&ev, show_reasoning_for_emit()) {
                        return;
                    }
                    // 投影 + 广播；P1 事件 None → 静默。
                    if let Some(frame) = ws::app_event_to_ws_frame(&ev) {
                        crate::web_api::desktop_preset::forward_ws_frame(&frame);
                        emit_bc.broadcast(&frame.to_string());
                    }
                },
                audio_cb,
            )
        } else {
            spawn_supervisor(
                SupervisorConfig {
                    client,
                    conversation: resolved.conversation,
                    capabilities: ModelCapabilities::all(),
                    audio,
                    config_path: Some(path.to_string_lossy().into_owned()),
                    mod_events: mod_events.clone(),
                },
                move |ev| {
                    if let crate::app_event::AppEvent::Conversation(
                        crate::app_event::ConversationUiEvent::Synthesizing { epoch },
                    ) = &ev
                        && !output_for_emit.level().available
                        && last_audio_error_epoch.swap(*epoch, std::sync::atomic::Ordering::Relaxed) != *epoch
                    {
                        let err = crate::app_event::AppEvent::Error(crate::app_event::AppErrorEvent {
                            code: "audio_device_unavailable".into(),
                            stage: "audio".into(),
                            message: "Windows 无法播放声音，文字回复已保留。请检查音频输出设备。".into(),
                            hint: None,
                            epoch: *epoch,
                            fatal: false,
                        });
                        if let Some(frame) = ws::app_event_to_ws_frame(&err) {
                            emit_bc.broadcast(&frame.to_string());
                        }
                    }
                    // M1R：同上——前端事件投影发布（与 WS 闸门正交）。
                    crate::supervisor::publish_frontend_event(
                        &frontend_events_for_emit2,
                        &ev,
                        &frontend_identity_for_emit2,
                    );
                    // 同上：思考帧受 `llm.show_reasoning` 门控。
                    if !ws::should_broadcast(&ev, show_reasoning_for_emit2()) {
                        return;
                    }
                    // 投影 + 广播；P1 事件 None → 静默。
                    if let Some(frame) = ws::app_event_to_ws_frame(&ev) {
                        crate::web_api::desktop_preset::forward_ws_frame(&frame);
                        emit_bc.broadcast(&frame.to_string());
                    }
                },
            )
        }
    });

    // 2026-11-16（热槽记忆 M4）：生产装配**打开**轮后「记」。
    // 缺省关是为了不污染「每轮恰好 N 次 LLM 请求」那组回归（见 supervisor.rs 的
    // `hot_recall` 字段注释）；这里打开才是产品行为。
    handle.enable_hot_recall();

    Ok((handle, playback))
}

/// 解析 web 模式下的配置文件路径：**cwd 优先，exe 目录兜底**（0.4.0 rc.1），
/// 都没有才回退 XDG 默认。与 `--chat` 同源，但 web 模式下**不**要求文件存在
/// （缺则 `AppSettings::default()`），仅打印提示。
///
/// # 为什么返回值必须是**绝对路径**（2026-09-14 点火实测抓到）
///
/// 这条路径不只是「打开哪个 toml」：它是所有**同目录派生物**的锚点——
/// `mods.json`、memory 的 `memory.jsonl`、persona 的导入卡。
/// 返回裸文件名（`live2d-ai.toml`）时 `Path::parent()` 是**空路径**，
/// Mod 侧（如 memory，已随「一 Mod 一本地仓库」移出主仓）的存储路径解析会把
/// 空目录过滤掉 → 存储路径 `None` → **Mod 显示「运行中」却一条也记不住**
///（`state.records=null`、`errors` 增长）。点火实测复现后统一绝对化。
///
/// # 0.4.7 rc.1（W4）：只读 HOME 的兜底已换成 config_paths 的绝对锚点
///
/// 旧实现没有 HOME 时回退**相对的** live2d-ai.toml：Windows 双击（进程环境没有
/// HOME）且包里 toml 被删 / 移走时，mods.json 落到 cwd，cwd 只读 → 勾选写盘 409
/// persist_failed。现在按 crate::config_paths 的优先级取**第一个可写绝对目录**
/// （XDG_CONFIG_HOME → HOME/.config → exe 目录 → APPDATA → LOCALAPPDATA），只读
/// 目录跳过；一个锚点都没有才退回系统临时目录（仍绝对）。**永不返回相对路径。**
pub fn config_path_for_web() -> String {
    let cwd = std::env::current_dir().ok();
    let exe = std::env::current_exe().ok();
    if let Some(found) = crate::host_layout::existing_config_path(cwd.as_deref(), exe.as_deref()) {
        return anchor_config_path(&found);
    }
    match crate::config_paths::production_config_dir() {
        Ok(dir) => dir.join("live2d-ai.toml").display().to_string(),
        Err(err) => {
            // 正常环境里 exe 目录 / HOME / APPDATA 总有一个绝对锚点；真全都没有时
            // 退回系统临时目录（**仍然绝对**，绝不返回相对路径），并在日志里留痕。
            tracing::warn!(error = %err, "配置目录锚点全部不可用，退回系统临时目录");
            std::env::temp_dir()
                .join("live2d-ai")
                .join("live2d-ai.toml")
                .display()
                .to_string()
        }
    }
}

/// 把配置路径**绝对化**（canonicalize 失败就退回 `cwd + path`）。
///
/// 抽成独立函数是为了**可回归**：见 `config_path_anchor_is_absolute`。
/// 不直接改 `resolve_store_path` 是因为根因在「锚点是相对路径」——
/// 让每个消费者各自兜底，只会把这同一个坑复制到下一个派生物上。
fn anchor_config_path(path: &std::path::Path) -> String {
    if let Ok(abs) = std::fs::canonicalize(path) {
        return abs.display().to_string();
    }
    match std::env::current_dir() {
        Ok(dir) => dir.join(path).display().to_string(),
        Err(_) => path.display().to_string(),
    }
}

/// Mod manifest：`<config_dir>/mods.json`（0.4.0 rc.1 起配置目录没有时用 exe
/// 目录那份兜底）；**不存在时回落到内建缺省**。
///
/// 格式：`{"mods":{"<id>":{"enabled":bool,"config":{...}}}}`。路径 = `live2d-ai.toml`
/// 同目录（web 模式下可能来自 cwd / exe 目录 / `~/.config/live2d-ai/`）。
/// 文件存在且可解析 → **完全覆盖**内建缺省；文件不存在 → [`default_mods_manifest`]。
fn mods_manifest_for_web() -> serde_json::Value {
    let path = mods_path_for_web();
    if let Some(v) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
    {
        return v;
    }
    default_mods_manifest()
}

/// `mods.json` 路径 = `live2d-ai.toml` 同目录（rc.4 M1 起也是**写回目标**；0.4.0 rc.1 起 exe 目录兜底）。
pub fn mods_path_for_web() -> std::path::PathBuf {
    let dir = std::path::Path::new(&config_path_for_web())
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    // 0.4.0 rc.1：配置目录没有 mods.json 时用 exe 目录那份兜底（读 / 写同一路径）。
    let exe = std::env::current_exe().ok();
    crate::host_layout::existing_mods_manifest(&dir, exe.as_deref())
        .unwrap_or_else(|| dir.join("mods.json"))
}

/// 内建缺省 Mod manifest（`mods.json` 缺失时使用；M1 修复）。
///
/// **2026-10-19（一 Mod 一本地仓库）：缺省不挂任何 Mod**——返回 `{"mods": {}}`。
/// 七个 Mod 实现各自一个本地仓库，主仓不再编译进任何工厂，所以没有 `mods.json`
/// 时注册表就是空表：`GET /api/v1/mods` 返回空列表、扩展区没有 Mod 卡，
/// `external/chat` / `voice/transcript` / `a2a` 两条路径因此始终 `404 mod_disabled`。
/// 要挂某个 Mod：维护者**手动**加回 Cargo 依赖 + `AVAILABLE_MOD_FACTORIES` 工厂 +
/// 这里的一行 manifest（`enabled` / `config`），见 `docs/architecture/two-repo-mods.md`。
///
/// # 历史（不删）
/// 0.2.0-rc.1 起缺省启用 `external-input`（直播弹幕 / 礼物经 Windows sidecar
/// 清洗后 `POST /api/v1/external/chat` 注入主链路）；2026-10-09（0.2.3-rc.1
/// 「开箱即用」）起缺省启用 `local-tts-melo`（`launch_mode = with_app`，开机
/// 拉起仓库自带 MeloTTS）。这两行已随「一 Mod 一本地仓库」移出主仓。
///
/// # 为什么缺省里**没有** TTS **Mod**（2026-09-11 用户裁决）
///
/// 语音合成是**核心链路**（LLM → TTS → 口型），不是可选扩展。
/// 它的端点唯一权威来源是 `live2d-ai.toml` 的 `[tts]` 段
/// （`base_url` / `voice` / `response_format` / `sample_rate` / `channels`），
/// 由 `live2d-ai-runtime` 直接读取并调用——**没有 Mod 夹在中间**。
/// 详细论证见 `docs/architecture/tts-is-core.md`。
fn default_mods_manifest() -> serde_json::Value {
    serde_json::json!({ "mods": {} })
}

/// 回收 supervisor 线程：server 退出后取回所有权并 join。
///
/// server 期间 ServerContext 持 Arc clone；server 退出后 ServerContext 被
/// drop（除非外部再持有），所以 `try_unwrap` 通常能成功。
fn reclaim_supervisor(handle: Arc<SupervisorHandle>) {
    match Arc::try_unwrap(handle) {
        Ok(h) => {
            h.quit();
            h.join();
        }
        Err(handle) => {
            // ServerContext 仍持 Arc（用户 Ctrl-C 时 server 可能未完全 drop）。
            // 退路：**必须真的 quit**（旧注释说 quit、代码只 warn，会让引擎在
            // 停止后继续跑）；不 join，交给进程退出回收。
            handle.quit();
            warn!("reclaim_supervisor: Arc 多 owner（ServerContext 仍存活），已 quit 不 join");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_path_falls_back_when_no_file() {
        let p = config_path_for_web();
        assert!(!p.is_empty());
        // **绝对路径**是契约（2026-09-14）：同目录派生物（mods.json /
        // memory.jsonl / persona 导入卡）的锚点，相对路径会让它们解析到空目录。
        assert!(
            std::path::Path::new(&p).is_absolute(),
            "配置路径必须绝对化（否则 memory 静默记不住）: {p}"
        );
    }

    /// **回归（2026-09-14 点火实测）**：任意存在的配置文件都被锚成绝对路径。
    ///
    /// 起因：cwd 里有 `live2d-ai.toml` 时 `config_path_for_web()` 直接回裸文件名
    /// → memory 的 `resolve_store_path` 因 `parent()` 为空而回 `None` →
    /// 「Mod 运行中却一条都记不住」。这条钉住根因，而不是钉某个消费者。
    #[test]
    fn config_path_anchor_is_absolute() {
        let dir = std::env::temp_dir().join(format!(
            "l2d-cfg-anchor-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("live2d-ai.toml");
        std::fs::write(&file, "[llm]\n").expect("write temp toml");
        let anchored = anchor_config_path(&file);
        assert!(
            std::path::Path::new(&anchored).is_absolute(),
            "锚点必须绝对：{anchored}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exit_codes_match_main_contract() {
        assert_eq!(EXIT_OK, 0);
        assert_eq!(EXIT_ERROR, 1);
        assert_eq!(EXIT_ENVIRONMENT, 3);
    }

    /// 2026-10-19（一 Mod 一本地仓库）：缺省 manifest **不含任何 Mod**。
    ///
    /// 理由：七个 Mod 实现各自一个本地仓库，主仓缺省不编译进任何工厂；没有
    /// `mods.json` 时注册表就是空表（扩展区无 Mod 卡，三条前置路由 404）。
    /// **挂载方式** = 维护者手动加回依赖 + 工厂表 + 本 manifest 一行；
    /// 缺省提交里不得夹带任何 Mod。
    #[test]
    fn default_mods_manifest_has_no_mods() {
        let m = default_mods_manifest();
        let mods = m["mods"]
            .as_object()
            .unwrap_or_else(|| panic!("mods 必须是对象：{m}"));
        assert!(
            mods.is_empty(),
            "缺省不挂任何 Mod（一 Mod 一本地仓库）；实际 {mods:?}"
        );
        // 「历史缺省项」单列一遍：防止有人「顺手」把它们加回缺省 manifest
        // 却不改本断言的理由（挂载必须同时改依赖 + 工厂表 + 这一行，见执行单）。
        for gone in [
            "external-input",
            "local-tts-melo",
            "local-llm",
            "local-tts",
            "voice-input",
            "wallpaper",
            "memory",
            "director",
            "local-engine",
            "persona",
        ] {
            assert!(
                mods.get(gone).is_none(),
                "`{gone}` 缺省不得出现在 manifest（挂载须维护者手动加回）"
            );
        }
    }

    /// M1R4R-5：`reclaim_supervisor` 的**多 owner** 分支必须真的 quit（旧实现
    /// 只 warn），否则引擎在停止后继续跑，follow-up 的 Weak 也可能仍 upgrade。
    #[test]
    fn reclaim_with_multiple_owners_actually_quits_the_supervisor() {
        let client = live2d_ai_runtime::OpenAiClient::new(
            live2d_ai_runtime::LlmConfig::new("http://127.0.0.1:1/v1", "m"),
            live2d_ai_runtime::TtsConfig::new("http://127.0.0.1:2/v1", "alloy"),
        )
        .expect("client");
        let sup: Arc<crate::supervisor::SupervisorHandle> =
            Arc::new(crate::supervisor::spawn_supervisor(
                crate::supervisor::SupervisorConfig {
                    client,
                    conversation: live2d_ai_runtime::ConversationConfig::new("人设"),
                    capabilities: live2d_ai_core::ModelCapabilities::all(),
                    audio: None,
                    config_path: None,
                    mod_events: None,
                },
                |_ev| {},
            ));
        let extra = Arc::clone(&sup);
        // 两个 owner：try_unwrap 失败 → Err 分支；必须 quit。
        reclaim_supervisor(Arc::clone(&extra));

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while extra.say("ping") {
            assert!(
                std::time::Instant::now() < deadline,
                "多 owner 回收必须真正 quit（旧实现只 warn，线程仍在）"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}
