//! file_watcher 的单测（M1R4 拆分文件，M1R4R 重写时序契约）。
//!
//! 覆盖：首跑窗口快照刷新、reload 失败/超时不刷桥、快照失败不刷桥、
//! **迟到成功最终收口**、快照刷新先于宿主刷新、并发等待不错配、以及
//! 「`.env` 旧 key → 新 key 时引擎与宿主都拿到新 key」的端到端证据。

use super::*;
use std::sync::atomic::AtomicU64;

/// 测试用停止标志：这些用例不测停止语义，保持 false。
static NEVER_STOP: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------- 夹具

/// 起一个真 supervisor（`config_path` 指向给定文件；`None` = reload no-op）。
fn spawn_with_path(
    config_path: Option<&std::path::Path>,
) -> Arc<crate::supervisor::SupervisorHandle> {
    let client = live2d_ai_runtime::OpenAiClient::new(
        live2d_ai_runtime::LlmConfig::new("http://127.0.0.1:1/v1", "m"),
        live2d_ai_runtime::TtsConfig::new("http://127.0.0.1:2/v1", "alloy"),
    )
    .expect("client");
    Arc::new(crate::supervisor::spawn_supervisor(
        crate::supervisor::SupervisorConfig {
            client,
            conversation: live2d_ai_runtime::ConversationConfig::new("人设"),
            capabilities: live2d_ai_core::ModelCapabilities::all(),
            audio: None,
            config_path: config_path.map(|p| p.to_string_lossy().into_owned()),
            mod_events: None,
        },
        |_ev| {},
    ))
}

fn source_of(sup: &Arc<crate::supervisor::SupervisorHandle>) -> SupervisorSource {
    let sup = Arc::clone(sup);
    Box::new(move || Some(Arc::clone(&sup)))
}

fn counting_hooks() -> (
    PostReloadHook,
    Arc<AtomicU64>,
    HostRefreshHook,
    Arc<AtomicU64>,
) {
    let post_calls = Arc::new(AtomicU64::new(0));
    let p = Arc::clone(&post_calls);
    let post: PostReloadHook = Box::new(move |_sup: Option<&Arc<SupervisorHandle>>| {
        p.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    let host_calls = Arc::new(AtomicU64::new(0));
    let h = Arc::clone(&host_calls);
    let host: HostRefreshHook = Box::new(move |_sup| {
        h.fetch_add(1, Ordering::SeqCst);
    });
    (post, post_calls, host, host_calls)
}

// ------------------------------------------------ 首跑窗口 / 失败 / 顺序

/// F-0002-01：**首跑窗口**（槽位空）下，外部修改仍必须刷新快照，只是不 reload。
#[test]
fn without_supervisor_still_refreshes_snapshots() {
    let source: SupervisorSource = Box::new(|| None);
    let (post, post_calls, host, host_calls) = counting_hooks();
    assert!(
        start_change(&source, Some(&post), Some(&host), &NEVER_STOP).is_none(),
        "没有 supervisor 时不得报告「待收口」"
    );
    assert_eq!(post_calls.load(Ordering::SeqCst), 1, "首跑窗口仍刷新快照");
    assert_eq!(host_calls.load(Ordering::SeqCst), 0, "没有引擎可刷");
}

/// reload **失败**（config_path 指向不存在的文件）：快照与宿主缓存都不刷新
/// ——引擎仍是旧配置，换快照会制造「界面新、引擎旧」的分代。
#[test]
fn reload_failure_refreshes_neither_snapshot_nor_host() {
    let bad = std::env::temp_dir().join("l2d-m1r4r-no-such-config.toml");
    let _ = std::fs::remove_file(&bad);
    let sup = spawn_with_path(Some(&bad));
    let source = source_of(&sup);
    let (post, post_calls, host, host_calls) = counting_hooks();

    assert!(start_change(&source, Some(&post), Some(&host), &NEVER_STOP).is_none());
    assert_eq!(
        post_calls.load(Ordering::SeqCst),
        0,
        "reload 失败：快照不得换到新的一代"
    );
    assert_eq!(host_calls.load(Ordering::SeqCst), 0, "reload 失败：不刷桥");
    drop(sup);
}

/// reload **成功**：先 `post_reload`（快照）后 `host_refresh`，且钩子拿到
/// 同一个 supervisor 句柄。
#[test]
fn success_refreshes_snapshot_before_host() {
    let sup = spawn_with_path(None);
    let order = Arc::new(std::sync::Mutex::new(Vec::<(&'static str, usize)>::new()));
    let o = Arc::clone(&order);
    let post: PostReloadHook = Box::new(move |_sup: Option<&Arc<SupervisorHandle>>| {
        o.lock().unwrap().push(("post", 0));
        Ok(())
    });
    let o = Arc::clone(&order);
    let sup_ptr = Arc::as_ptr(&sup) as usize;
    let host: HostRefreshHook = Box::new(move |s| {
        o.lock().unwrap().push(("host", Arc::as_ptr(s) as usize));
    });
    let source = source_of(&sup);

    assert!(start_change(&source, Some(&post), Some(&host), &NEVER_STOP).is_none());
    let order = order.lock().unwrap();
    assert_eq!(order.len(), 2, "两个钩子都要跑");
    assert_eq!(order[0].0, "post", "快照刷新必须先于宿主刷新");
    assert_eq!(order[1].0, "host");
    assert_eq!(order[1].1, sup_ptr);
    drop(order);
    drop(sup);
}

/// **快照刷新失败**（`post_reload` 返回 Err）→ 宿主旁路缓存不得刷新。
#[test]
fn snapshot_failure_skips_host_refresh() {
    let sup = spawn_with_path(None);
    let post: PostReloadHook = Box::new(|_sup| Err("解析失败".to_string()));
    let host_calls = Arc::new(AtomicU64::new(0));
    let h = Arc::clone(&host_calls);
    let host: HostRefreshHook = Box::new(move |_sup| {
        h.fetch_add(1, Ordering::SeqCst);
    });
    let source = source_of(&sup);

    assert!(start_change(&source, Some(&post), Some(&host), &NEVER_STOP).is_none());
    assert_eq!(
        host_calls.load(Ordering::SeqCst),
        0,
        "快照没换成新的一代 → 不得刷桥"
    );
    drop(sup);
}

// ------------------------------------------------ 超时 → 迟到完成

/// **超时后迟到成功最终收口**（M1R4R 一.2）：等待者超时离开后，请求的代次
/// 仍留在协调器里；supervisor 稍后真正完成那次 reload 时，
/// `reload_completed_generation()` / `last_reload_outcome()` 必须能观测到
/// ——watcher 的轮询分支据此刷新快照与宿主缓存（不需要用户再手改文件）。
#[test]
fn late_completion_after_timeout_still_refreshes_host() {
    let sup = spawn_with_path(None);
    let (_post, post_calls, host, host_calls) = counting_hooks();

    // 只登记、不投递 reload：模拟「等 5s 超时、等待者已离开」的状态。
    let gen_id = sup.register_reload_waiter_for_test();
    assert!(
        sup.reload_completed_generation() < gen_id,
        "尚未完成：代次不得被记成已落定"
    );
    assert_eq!(host_calls.load(Ordering::SeqCst), 0);

    // 稍后真实触发一次 reload（真实场景 = supervisor 忙完那一轮后的兜底）。
    sup.reload();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while sup.reload_completed_generation() < gen_id {
        assert!(
            std::time::Instant::now() < deadline,
            "reload 未在限期内完成"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    // 模拟 watcher 循环的迟到收口分支。
    let outcome = sup.last_reload_outcome().expect("完成即有结果记录");
    let post_late: PostReloadHook = Box::new(|_sup| Ok(()));
    settle_change(&sup, &outcome, Some(&post_late), Some(&host), &NEVER_STOP);
    assert_eq!(post_calls.load(Ordering::SeqCst), 0, "超时分支尚未跑快照");
    assert_eq!(host_calls.load(Ordering::SeqCst), 1, "迟到完成必须刷桥");
    drop(sup);
}

/// **并发等待不错配**：watcher 与 PATCH 同时等 reload——两者都必须拿到
/// 同一次完成的结果（旧单槽实现会让先到者超时、后到者被覆盖）。
#[test]
fn concurrent_waiters_share_the_completion() {
    let sup = spawn_with_path(None);
    let mut joins = Vec::new();
    for _ in 0..2 {
        let sup = Arc::clone(&sup);
        joins.push(std::thread::spawn(move || {
            sup.reload_reported(std::time::Duration::from_secs(2))
        }));
    }
    for j in joins {
        let got = j.join().expect("等待线程");
        assert!(
            matches!(got, Some(Ok(()))),
            "并发等待者都必须拿到成功结果：{got:?}"
        );
    }
    assert!(sup.reload_completed_generation() >= 1);
    drop(sup);
}

// ------------------------------------------------ 真实 .env 换代（引擎 + 宿主）

/// **`.env` 旧 key → 新 key：引擎与 HOST 都拿到新 key**（M1R4R 一.1）。
///
/// 关键断言在 `post` 钩子里：它**不刷新**密钥快照，只读 `secrets::lookup`。
/// 因此读到 "new" 只可能来自 reload 自身的「解析前刷新」——把该刷新去掉
/// （旧实现：reload 之后由 post_reload 才刷新）时这里必然是 "old"。
#[test]
fn env_key_change_reaches_engine_and_host_in_one_generation() {
    let _guard = crate::test_globals::lock();

    let dir = std::env::temp_dir().join(format!("l2d-m1r4r-env-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let env_file = dir.join(".env");
    let config_path = dir.join("live2d-ai.toml");

    // 锚定前记录（结束时尽可能恢复）。
    let before = live2d_ai_runtime::secrets::anchored_env_file();
    live2d_ai_runtime::secrets::anchor_env_file(&env_file).unwrap();
    std::fs::write(&env_file, "L2D_TEST_KEY=old\n").unwrap();
    live2d_ai_runtime::secrets::refresh_from_disk().unwrap();

    // 配置引用该环境变量（reload 的 resolve 会走 secrets::lookup）。
    let mut settings = live2d_ai_runtime::AppSettings::default();
    settings.llm.base_url = "http://127.0.0.1:1/v1".to_string();
    settings.llm.model = "test-model".to_string();
    settings.llm.api_key_env = Some("L2D_TEST_KEY".to_string());
    settings.tts.base_url = "http://127.0.0.1:2/v1".to_string();
    settings.tts.voice = "alloy".to_string();
    std::fs::write(&config_path, settings.to_toml_string()).unwrap();

    let sup = spawn_with_path(Some(&config_path));
    // 手改 .env：不刷新快照（模拟外部编辑）。
    std::fs::write(&env_file, "L2D_TEST_KEY=new\n").unwrap();

    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let s = Arc::clone(&seen);
    let post: PostReloadHook = Box::new(move |_sup: Option<&Arc<SupervisorHandle>>| {
        // 故意**不**刷新：这里读到的值只可能来自 reload 的解析前刷新。
        s.lock()
            .unwrap()
            .push(live2d_ai_runtime::secrets::lookup("L2D_TEST_KEY").unwrap_or_default());
        Ok(())
    });
    let host_seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let h = Arc::clone(&host_seen);
    let host: HostRefreshHook = Box::new(move |_sup| {
        h.lock()
            .unwrap()
            .push(live2d_ai_runtime::secrets::lookup("L2D_TEST_KEY").unwrap_or_default());
    });
    let source = source_of(&sup);

    assert!(start_change(&source, Some(&post), Some(&host), &NEVER_STOP).is_none());
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        ["new".to_string()],
        "引擎解析前必须刷新密钥快照（旧 key 会让 supervisor 落在旧代）"
    );
    assert_eq!(
        host_seen.lock().unwrap().as_slice(),
        ["new".to_string()],
        "宿主桥读到的也必须是新 key（同一代）"
    );

    drop(sup);
    // 恢复锚定（失败不影响断言；清理临时目录内容）。
    match before {
        Some(p) => {
            let _ = live2d_ai_runtime::secrets::anchor_env_file(&p);
        }
        None => {
            // 锚到稳定目录（不要指向随后会被删除的测试目录，否则后续 watcher
            // 的 env 目录不存在）。
            let _ = live2d_ai_runtime::secrets::anchor_env_file(
                std::env::temp_dir().join("l2d-m1r4r-restored.env"),
            );
        }
    }
    let _ = live2d_ai_runtime::secrets::refresh_from_disk();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 监听计划

/// ③（0.7.0 P1.4）：watcher 目标 = 配置文件 + **锚定 `.env` 的父目录与文件名**，
/// 不再硬编码「配置同目录的 `.env`」。纯函数注入路径，不碰全局锚定。
#[test]
fn watch_plan_uses_anchored_env_dir_and_name() {
    let config_dir = std::env::temp_dir().join("l2d-watch-plan-config");
    let env_dir = std::env::temp_dir().join("l2d-watch-plan-home");
    let config = config_dir.join("live2d-ai.toml");
    // 文件名也不假设必须是 `.env`（LIVE2D_AI_ENV_FILE 可显式指定任意名）。
    let env = env_dir.join("custom.keys");
    let plan = watch_plan(&config, &env).expect("监听计划");
    assert_eq!(
        plan.dirs,
        vec![config_dir.clone(), env_dir.clone()],
        "配置目录与密钥目录不同 → 两个目录都要监听"
    );
    assert!(
        plan.targets
            .contains(&(config_dir, std::ffi::OsString::from("live2d-ai.toml")))
    );
    assert!(
        plan.targets
            .contains(&(env_dir, std::ffi::OsString::from("custom.keys"))),
        "监视目标必须带锚定路径的父目录 + 文件名：{:?}",
        plan.targets
    );
}

/// 同目录时只监听一次目录（不重复 watch），但两个文件名都要在目标里。
#[test]
fn watch_plan_dedupes_shared_dir() {
    let dir = std::env::temp_dir().join("l2d-watch-plan-same");
    let plan = watch_plan(&dir.join("live2d-ai.toml"), &dir.join(".env")).expect("监听计划");
    assert_eq!(plan.dirs, vec![dir.clone()], "同目录只 watch 一次");
    assert_eq!(plan.targets.len(), 2);
}
