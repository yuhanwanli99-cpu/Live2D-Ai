//! file_watcher 的 M1R4R 时序/代次测试族（拆分文件，保持 ≤500 行门禁）。
//!
//! 覆盖：按代保存结果、防抖中停止的有界 Drop、真实 notify 的两次
//! tmp→rename 收敛、reload 失败不提交新密钥快照。

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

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
    let post: PostReloadHook = Box::new(
        move |_s: Option<&Arc<crate::supervisor::SupervisorHandle>>| {
            p.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
    );
    let host_calls = Arc::new(AtomicU64::new(0));
    let h = Arc::clone(&host_calls);
    let host: HostRefreshHook = Box::new(move |_sup| {
        h.fetch_add(1, Ordering::SeqCst);
    });
    (post, post_calls, host, host_calls)
}

/// 一份最小合法配置（`system_prompt` 用作「哪一代」的标记）。
fn config_with_prompt(prompt: &str) -> String {
    let mut s = live2d_ai_runtime::AppSettings::default();
    s.llm.base_url = "http://127.0.0.1:1/v1".to_string();
    s.llm.model = "test-model".to_string();
    s.tts.base_url = "http://127.0.0.1:2/v1".to_string();
    s.tts.voice = "alloy".to_string();
    s.persona.system_prompt = prompt.to_string();
    s.to_toml_string()
}

/// 每代结果**按代保存**：gen1=Ok 之后 gen2=Err，不能把 gen2 的结果当成 gen1。
#[test]
fn outcomes_are_kept_per_generation() {
    let _guard = crate::test_globals::lock();
    let dir = std::env::temp_dir().join(format!("l2d-m1r4r-gen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = dir.join("live2d-ai.toml");
    std::fs::write(&cfg, config_with_prompt("A")).unwrap();
    let sup = spawn_with_path(Some(&cfg));

    let (g1, o1) = sup.reload_reported_gen(std::time::Duration::from_secs(2));
    assert!(matches!(o1, Some(Ok(()))), "第一代必须成功: {o1:?}");

    // 写坏配置 → 第二代失败。
    std::fs::write(&cfg, "这不是 = = 合法 TOML [").unwrap();
    let (g2, o2) = sup.reload_reported_gen(std::time::Duration::from_secs(2));
    assert!(matches!(o2, Some(Err(_))), "第二代必须失败: {o2:?}");

    // 关键：按代取，gen1 仍是 Ok（不被 gen2 的 Err 覆盖）。
    assert_eq!(sup.reload_outcome_for(g1), Some(Ok(())));
    assert!(matches!(sup.reload_outcome_for(g2), Some(Err(_))));

    // 反向：失败后修好，下一代成功，旧失败仍在。
    std::fs::write(&cfg, config_with_prompt("C")).unwrap();
    let (g3, o3) = sup.reload_reported_gen(std::time::Duration::from_secs(2));
    assert!(matches!(o3, Some(Ok(()))));
    assert!(matches!(sup.reload_outcome_for(g2), Some(Err(_))));
    assert_eq!(sup.reload_outcome_for(g3), Some(Ok(())));

    drop(sup);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 防抖中 stop：Drop 有上界、且不再产生任何快照/桥副作用。
#[test]
fn drop_during_debounce_is_bounded_and_side_effect_free() {
    let _guard = crate::test_globals::lock();
    let dir = std::env::temp_dir().join(format!("l2d-m1r4r-stop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = dir.join("live2d-ai.toml");
    std::fs::write(&cfg, config_with_prompt("A")).unwrap();
    let sup = spawn_with_path(Some(&cfg));
    let source = source_of(&sup);
    let (post, post_calls, host, host_calls) = counting_hooks();

    let watcher =
        FileWatcher::watch_config(&cfg, source, 3000, Some(post), Some(host)).expect("watcher");
    std::thread::sleep(std::time::Duration::from_millis(300));
    // 触发事件 → 线程进入 3s 防抖。
    std::fs::write(&cfg, config_with_prompt("B")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));

    let t0 = std::time::Instant::now();
    drop(watcher);
    let elapsed = t0.elapsed();
    assert!(
        elapsed < std::time::Duration::from_millis(1500),
        "Drop 不得被防抖/在飞等待拖住：{elapsed:?}"
    );
    assert_eq!(post_calls.load(Ordering::SeqCst), 0, "stop 后不得再刷快照");
    assert_eq!(host_calls.load(Ordering::SeqCst), 0, "stop 后不得再刷桥");
    drop(sup);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 真实 notify 的 tmp→rename **连续两次保存**：第二次必须在第一次
/// **post 未收口**时到达（闸门保证，不靠固定 sleep），最终收敛到最新代。
#[test]
fn notify_rename_saves_converge_on_latest_generation() {
    let _guard = crate::test_globals::lock();
    let dir = std::env::temp_dir().join(format!("l2d-m1r4r-notify-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = dir.join("live2d-ai.toml");
    std::fs::write(&cfg, config_with_prompt("v1")).unwrap();
    let sup = spawn_with_path(Some(&cfg));
    let source = source_of(&sup);

    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen_post = Arc::clone(&seen);
    let entered = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let entered_hook = Arc::clone(&entered);
    let release_hook = Arc::clone(&release);
    let post: PostReloadHook = Box::new(
        move |s: Option<&Arc<crate::supervisor::SupervisorHandle>>| {
            if let Some(prompt) = s
                .and_then(|h| h.last_reloaded_settings())
                .map(|st| st.persona.system_prompt)
            {
                seen_post.lock().unwrap().push(prompt);
            }
            // 第一次 post 卡住：保证第二次保存发生在「第一轮 reload 已完成、
            // post/HOST 尚未收口」的窗口内。
            if !entered_hook.swap(true, Ordering::SeqCst) {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while !release_hook.load(Ordering::SeqCst) {
                    assert!(std::time::Instant::now() < deadline, "闸门未被释放");
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
            Ok(())
        },
    );
    let host_calls = Arc::new(AtomicU64::new(0));
    let h = Arc::clone(&host_calls);
    let host: HostRefreshHook = Box::new(move |_s| {
        h.fetch_add(1, Ordering::SeqCst);
    });

    let watcher =
        FileWatcher::watch_config(&cfg, source, 20, Some(post), Some(host)).expect("watcher");
    std::thread::sleep(std::time::Duration::from_millis(400));

    // 第一次保存 → 等它进入 post（闸门内）。
    let tmp = dir.join("v2.tmp");
    std::fs::write(&tmp, config_with_prompt("v2")).unwrap();
    std::fs::rename(&tmp, &cfg).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !entered.load(Ordering::SeqCst) {
        assert!(std::time::Instant::now() < deadline, "第一轮 post 未开始");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // 第二次保存：此刻第一轮的 post 仍卡住（trailing 未处理）。
    let tmp = dir.join("v3.tmp");
    std::fs::write(&tmp, config_with_prompt("v3")).unwrap();
    std::fs::rename(&tmp, &cfg).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    release.store(true, Ordering::SeqCst);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if seen.lock().unwrap().last().map(String::as_str) == Some("v3") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "未收敛到最新代：{:?}",
            seen.lock().unwrap()
        );
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    drop(watcher);
    assert!(host_calls.load(Ordering::SeqCst) >= 1);
    drop(sup);
    let _ = std::fs::remove_dir_all(&dir);
}

/// M1R4R：Drop **有上界**——线程卡在用户钩子（真实可能的慢刷新）里时，
/// 2s 后必须分离返回；旧的无上界 join 会等到钩子结束（4s）。
#[test]
fn drop_is_bounded_even_when_a_hook_is_slow() {
    let _guard = crate::test_globals::lock();
    let dir = std::env::temp_dir().join(format!("l2d-m1r4r-slowhook-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = dir.join("live2d-ai.toml");
    std::fs::write(&cfg, config_with_prompt("A")).unwrap();
    let sup = spawn_with_path(Some(&cfg));
    let source = source_of(&sup);

    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let post: PostReloadHook = Box::new(move |_s| {
        let _ = started_tx.send(());
        std::thread::sleep(std::time::Duration::from_secs(4));
        Ok(())
    });

    let host_calls = Arc::new(AtomicU64::new(0));
    let h = Arc::clone(&host_calls);
    let host: HostRefreshHook = Box::new(move |_s| {
        h.fetch_add(1, Ordering::SeqCst);
    });
    let watcher =
        FileWatcher::watch_config(&cfg, source, 0, Some(post), Some(host)).expect("watcher");
    std::thread::sleep(std::time::Duration::from_millis(300));
    std::fs::write(&cfg, config_with_prompt("B")).unwrap();
    started_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("钩子必须开始执行");

    let t0 = std::time::Instant::now();
    drop(watcher);
    let elapsed = t0.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(3),
        "Drop 必须在上界内返回（实际 {elapsed:?}）"
    );
    // Drop 分离的线程随后从钩子返回：**不得再刷 HOST**（stop 门禁）。
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert_eq!(
        host_calls.load(Ordering::SeqCst),
        0,
        "stop 后（含 Drop 分离的线程）不得再产生 HOST 副作用"
    );
    drop(sup);
    let _ = std::fs::remove_dir_all(&dir);
}

/// M1R4R：**reload 失败不得提交新密钥快照**（引擎 Old、lookup New 的跨代）。
/// 覆盖 TOML 解析失败、URL/环境解析失败（候选快照已读、尚未提交），以及
/// 成功路径对照。`OpenAiClient::new` 在参数通过 resolve 后不可注入失败。
#[test]
fn failed_reload_keeps_old_secret_snapshot() {
    let _guard = crate::test_globals::lock();
    let dir = std::env::temp_dir().join(format!("l2d-m1r4r-secret-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let env_file = dir.join(".env");
    let cfg = dir.join("live2d-ai.toml");
    let before = live2d_ai_runtime::secrets::anchored_env_file();
    live2d_ai_runtime::secrets::anchor_env_file(&env_file).unwrap();
    std::fs::write(&env_file, "L2D_ROLLBACK_KEY=old\n").unwrap();
    live2d_ai_runtime::secrets::refresh_from_disk().unwrap();
    std::fs::write(&env_file, "L2D_ROLLBACK_KEY=new\n").unwrap();
    assert_eq!(
        live2d_ai_runtime::secrets::lookup("L2D_ROLLBACK_KEY").as_deref(),
        Some("old"),
        "前提：全局快照仍是旧值"
    );

    std::fs::write(&cfg, config_with_prompt("A")).unwrap();
    let sup = spawn_with_path(Some(&cfg));

    // ① TOML 解析失败。
    std::fs::write(&cfg, "这不是 = = 合法 TOML [").unwrap();
    assert!(matches!(
        sup.reload_reported(std::time::Duration::from_secs(2)),
        Some(Err(_))
    ));
    assert_eq!(
        live2d_ai_runtime::secrets::lookup("L2D_ROLLBACK_KEY").as_deref(),
        Some("old"),
        "TOML 失败后全局密钥快照必须保持旧一代"
    );

    // ② URL 解析失败（候选已读、未提交）。
    let mut bad = live2d_ai_runtime::AppSettings::default();
    bad.llm.base_url = "不是 URL".to_string();
    bad.llm.model = "m".to_string();
    bad.tts.base_url = "http://127.0.0.1:2/v1".to_string();
    std::fs::write(&cfg, bad.to_toml_string()).unwrap();
    assert!(matches!(
        sup.reload_reported(std::time::Duration::from_secs(2)),
        Some(Err(_))
    ));
    assert_eq!(
        live2d_ai_runtime::secrets::lookup("L2D_ROLLBACK_KEY").as_deref(),
        Some("old"),
        "URL 失败后全局密钥快照必须保持旧一代"
    );

    // ③ 成功路径：此时才提交。
    std::fs::write(&cfg, config_with_prompt("B")).unwrap();
    assert!(matches!(
        sup.reload_reported(std::time::Duration::from_secs(2)),
        Some(Ok(()))
    ));
    assert_eq!(
        live2d_ai_runtime::secrets::lookup("L2D_ROLLBACK_KEY").as_deref(),
        Some("new"),
        "成功后快照才换代"
    );

    drop(sup);
    match before {
        Some(p) => {
            let _ = live2d_ai_runtime::secrets::anchor_env_file(&p);
        }
        None => {
            let _ = live2d_ai_runtime::secrets::anchor_env_file(
                std::env::temp_dir().join("l2d-m1r4r-restored.env"),
            );
        }
    }
    let _ = live2d_ai_runtime::secrets::refresh_from_disk();
    let _ = std::fs::remove_dir_all(&dir);
}
