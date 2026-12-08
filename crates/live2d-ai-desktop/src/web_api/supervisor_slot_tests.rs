//! `supervisor_slot` 的测试（拆分文件，保持 ≤500 行棘轮）。

use super::*;

/// 槽位基础：空 → set → try_get → take → 二次 take = None。
///
/// 2026-10-06（F-0002-02）：旧实现只断言「新槽位空 / 空槽位 take=None」——
/// 测试名承诺的 set / try_get / take 三条**一条都没验**。现在真走一遍。
#[test]
fn slot_lifecycle_set_get_take() {
    let slot = SupervisorSlot::new();
    assert!(slot.try_get().is_none(), "新槽位应空");
    assert!(slot.take().is_none(), "空槽位 take = None");

    let handle = test_handle();
    slot.set(Arc::clone(&handle));
    let got = slot.try_get().expect("set 之后 try_get 必须借出");
    assert!(
        Arc::ptr_eq(&got, &handle),
        "try_get 借出的必须是同一个 handle"
    );

    let taken = slot.take().expect("take 必须取走 set 进去的那个");
    assert!(
        Arc::ptr_eq(&taken, &handle),
        "take 出来的必须是同一个 handle"
    );
    assert!(slot.try_get().is_none(), "take 之后槽位回到空");
    assert!(slot.take().is_none(), "二次 take = None");
}

/// 锁毒化降级：毒化**槽位自己的锁**后，读 / 写 / 拿都不得 panic。
///
/// 2026-10-06（F-0002-02）：旧测试构造的是一个 RwLock<Option<Arc<()>>> 且
/// 毒化它，然后 SupervisorSlot::new() 造了一把**全新未毒化**的锁 —— 断言
/// 「try_get 返回 None」与毒化无关（把 try_get 改成 unlocked() 同样绿）。
/// 现在先钉住「这把锁真的被毒化了」，再验降级语义（读=None、写=no-op）。
#[test]
fn slot_poisoned_degrades_without_panic() {
    let slot = SupervisorSlot::new();
    let inner = slot.inner_arc();
    let _ = std::thread::spawn(move || {
        let _guard = inner.write().expect("fresh lock");
        panic!("故意 panic：毒化 SupervisorSlot 自己的锁");
    })
    .join();
    assert!(
        slot.inner_arc().is_poisoned(),
        "前提不成立：这把锁没被毒化，后面的断言就是空转"
    );

    assert!(
        slot.try_get().is_none(),
        "毒化时读路径降级为 None，不 panic"
    );
    slot.set(test_handle()); // 毒化时写路径 = no-op（不得 panic）
    assert!(slot.try_get().is_none(), "毒化时 set 是 no-op：读仍为 None");
    assert!(slot.take().is_none(), "毒化时 take = None，不 panic");
}
/// S-001（2026-10-16）：「保存成功」与「引擎装上」是两件事。
///
/// 热重载失败时 `ensure_after_patch` **不得**回 `Applied`——那正是界面写
/// 「已保存并生效」的唯一来源。这里用一份语法错的配置走真实的失败路径。
#[test]
fn ensure_after_patch_reports_a_failed_reload() {
    let path = std::env::temp_dir().join(format!("l2d-slot-s001-{}.toml", std::process::id()));
    std::fs::write(&path, "llm = [这不是 toml").expect("写坏配置");
    let path_str = path.to_string_lossy().into_owned();

    let slot = SupervisorSlot::new();
    let handle = test_handle_at(&path_str);
    // 先同步等一次，确认 supervisor 线程已经进了空闲 select——
    // 否则下面那次 250ms 的等待量的是「线程起没起来」，不是本次断言。
    let warm = handle.reload_reported(std::time::Duration::from_secs(5));
    assert!(
        matches!(warm, Some(Err(_))),
        "坏配置必须回报失败，got {warm:?}"
    );
    slot.set(handle);

    let status = slot.ensure_after_patch(
        &path_str,
        ws::Broadcaster::new(),
        Arc::new(StatusContext::new(
            live2d_ai_runtime::AppSettings::default(),
            path_str.clone(),
            None,
        )),
        Arc::new(std::sync::Mutex::new(
            crate::mod_registry::ModRegistry::new(NO_MODS, &serde_json::json!({})),
        )),
        // M1：动态装配路径的两个新入参（本用例走既有 handle 分支，
        // hub / gate 不会被触碰，给共享的空实例即可）。
        std::sync::Arc::new(live2d_ai_mod_system::FrontendEventHub::new()),
        std::sync::Arc::new(crate::web_api::playback_gate::PlaybackGate::new()),
        Arc::default(),
        // M1R：空 PlaybackSource（本用例不触动态装配成功分支）。
        crate::web_api::mod_capabilities::PlaybackSource::new(),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    assert_eq!(
        status,
        ApplyStatus::ReloadFailed,
        "热重载失败必须如实回报：引擎仍是旧配置"
    );
    let _ = std::fs::remove_file(&path);
}

/// 空工厂表（本测试只需要一个能构造的 `ModRegistry`，不启用任何 Mod）。
static NO_MODS: &[&dyn live2d_ai_mod_system::ModFactory] = &[];

/// 指到 `config_path` 的真实 supervisor（与 [`test_handle`] 同形，只多一个路径）。
fn test_handle_at(config_path: &str) -> Arc<SupervisorHandle> {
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
            config_path: Some(config_path.to_string()),
            mod_events: None,
        },
        |_ev| {},
    ))
}

/// 测试专用 helper：构造一个 fake `SupervisorHandle`（绕过真实
/// `spawn_supervisor`，仅用于槽位 API 边界检查）。
///
/// **实现**：把一个永远不会跑 supervisor 线程的 `Arc` 假扮——`Arc`
/// 是引用计数包装；只要**不**调用 `handle.say/quit/join` 等
/// channel-backed 方法就安全。但本 helper **不**直接构造真
/// `SupervisorHandle`（字段私有）——所以 `set` 路径要走 try_get /
/// take 时**不**调用 `set(test_handle())`，仅当锁可用时设置。
fn test_handle() -> Arc<SupervisorHandle> {
    // 用 `spawn_supervisor` 真实构造（指向不可达端点，线程很快 idle；
    // 测试结束 `drop` 时由 `Arc::drop` → `quit` + `join` 自动清理）。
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
            config_path: None,
            mod_events: None,
        },
        |_ev| {},
    ))
}

// ------------------------------------------------ M1R4R：queued 后续收口

fn write_cfg(path: &std::path::Path, prompt: &str, bad_url: bool) {
    let mut s = live2d_ai_runtime::AppSettings::default();
    s.persona.system_prompt = prompt.to_string();
    s.llm.model = "m".to_string();
    s.llm.base_url = if bad_url {
        "不是 URL".to_string()
    } else {
        "http://127.0.0.1:1/v1".to_string()
    };
    s.tts.base_url = "http://127.0.0.1:2/v1".to_string();
    std::fs::write(path, s.to_toml_string()).unwrap();
}

/// queued 之后的真实成功：follow-up 必须把 Status 安装到引擎同一代。
#[test]
fn queued_followup_installs_status_on_delayed_success() {
    let _guard = crate::test_globals::lock();
    let dir = std::env::temp_dir().join(format!("l2d-settle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("live2d-ai.toml");
    write_cfg(&path, "B", false);
    let mut a = live2d_ai_runtime::AppSettings::default();
    a.persona.system_prompt = "A".to_string();
    let status = Arc::new(StatusContext::new(
        a,
        path.to_string_lossy().into_owned(),
        None,
    ));
    let sup = test_handle_at(&path.to_string_lossy());

    let gen_id = sup.register_reload_waiter_for_test();
    let queued = run_followup(gen_id, Arc::clone(&sup), Arc::clone(&status));
    assert_eq!(queued, ApplyStatus::Queued);
    sup.reload();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while status.settings_snapshot().persona.system_prompt != "B" {
        assert!(
            std::time::Instant::now() < deadline,
            "queued 成功后 Status 未收口"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    drop(sup);
    let _ = std::fs::remove_dir_all(&dir);
}

/// queued 之后的最终失败：Status 保持旧代（不刷、不猜）。
#[test]
fn queued_followup_keeps_status_on_delayed_failure() {
    let _guard = crate::test_globals::lock();
    let dir = std::env::temp_dir().join(format!("l2d-settle-fail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("live2d-ai.toml");
    write_cfg(&path, "B", true);
    let mut a = live2d_ai_runtime::AppSettings::default();
    a.persona.system_prompt = "A".to_string();
    let status = Arc::new(StatusContext::new(
        a,
        path.to_string_lossy().into_owned(),
        None,
    ));
    let sup = test_handle_at(&path.to_string_lossy());

    let gen_id = sup.register_reload_waiter_for_test();
    let queued = run_followup(gen_id, Arc::clone(&sup), Arc::clone(&status));
    assert_eq!(queued, ApplyStatus::Queued);
    sup.reload();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while sup.reload_completed_generation() < gen_id {
        assert!(std::time::Instant::now() < deadline, "reload 未落定");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // 给 follow-up 一点时间（它应当不安装任何东西）。
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(
        status.settings_snapshot().persona.system_prompt,
        "A",
        "延迟失败必须保持旧代"
    );
    drop(sup);
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------ M1R4R-4：按代 settings / stop / 去重

fn run_followup(
    gen_id: u64,
    sup: Arc<SupervisorHandle>,
    status: Arc<StatusContext>,
) -> ApplyStatus {
    on_reload_timeout(
        gen_id,
        sup,
        status,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
}

fn pristine_status(path: &std::path::Path, prompt: &str) -> Arc<StatusContext> {
    let mut a = live2d_ai_runtime::AppSettings::default();
    a.persona.system_prompt = prompt.to_string();
    Arc::new(StatusContext::new(
        a,
        path.to_string_lossy().into_owned(),
        None,
    ))
}

/// gen1=Ok(A) → gen2=Ok(B)：gen1 的迟读必须装 A（本代），不得被 B 冒充。
#[test]
fn followup_uses_settings_of_its_own_generation() {
    let _guard = crate::test_globals::lock();
    FOLLOWUP_SETTLED.store(0, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("l2d-settle-gen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("live2d-ai.toml");
    write_cfg(&path, "A", false);
    let status = pristine_status(&path, "X");
    let sup = test_handle_at(&path.to_string_lossy());

    let (g1, o1) = sup.reload_reported_gen(std::time::Duration::from_secs(2));
    assert!(matches!(o1, Some(Ok(()))));
    write_cfg(&path, "B", false);
    let (g2, o2) = sup.reload_reported_gen(std::time::Duration::from_secs(2));
    assert!(matches!(o2, Some(Ok(()))));

    assert_eq!(
        sup.reload_settings_for(g1).map(|s| s.persona.system_prompt),
        Some("A".to_string())
    );
    assert_eq!(
        sup.reload_settings_for(g2).map(|s| s.persona.system_prompt),
        Some("B".to_string())
    );

    // gen1 迟读：必须装 A（不是最新一代的 B），且刷一次 HOST。
    let queued = run_followup(g1, Arc::clone(&sup), Arc::clone(&status));
    assert_eq!(queued, ApplyStatus::Queued);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while status.settings_snapshot().persona.system_prompt != "A" {
        assert!(std::time::Instant::now() < deadline, "gen1 未装回 A");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(
        FOLLOWUP_SETTLED.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "成功收口必须走一次 install+HOST"
    );
    drop(sup);
    let _ = std::fs::remove_dir_all(&dir);
}

/// gen1=Err → gen2=Ok：gen1 不能装任何东西（不得用 gen2 的 settings）。
#[test]
fn followup_of_failed_generation_installs_nothing() {
    let _guard = crate::test_globals::lock();
    FOLLOWUP_SETTLED.store(0, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("l2d-settle-genfail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("live2d-ai.toml");
    write_cfg(&path, "B", true); // 坏 URL -> Err
    let status = pristine_status(&path, "X");
    let sup = test_handle_at(&path.to_string_lossy());

    let (g1, o1) = sup.reload_reported_gen(std::time::Duration::from_secs(2));
    assert!(matches!(o1, Some(Err(_))));
    write_cfg(&path, "C", false);
    let (_g2, o2) = sup.reload_reported_gen(std::time::Duration::from_secs(2));
    assert!(matches!(o2, Some(Ok(()))));

    let _ = run_followup(g1, Arc::clone(&sup), Arc::clone(&status));
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert_eq!(
        status.settings_snapshot().persona.system_prompt,
        "X",
        "失败代不得安装任何 settings（包括后续代的）"
    );
    assert_eq!(
        FOLLOWUP_SETTLED.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "失败代不得收口（不装 Status、不刷 HOST）"
    );
    drop(sup);
    let _ = std::fs::remove_dir_all(&dir);
}

/// stop 后即使 supervisor 被其它强引用保活、且 reload 随后成功，也不得
/// 安装 Status / 刷 HOST（显式停止状态优先，Weak 不足以证明 stop）。
#[test]
fn followup_stops_without_side_effects_after_shutdown() {
    let _guard = crate::test_globals::lock();
    FOLLOWUP_SETTLED.store(0, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("l2d-settle-stop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("live2d-ai.toml");
    write_cfg(&path, "B", false);
    let status = pristine_status(&path, "X");
    let sup = test_handle_at(&path.to_string_lossy());

    // 生产形状：StatusContext 的 epoch/performance 闭包 + 桌宠桥都持强 Arc。
    {
        let h = Arc::clone(&sup);
        status.set_epoch_source(Box::new(move || h.current_epoch()));
    }
    {
        let h = Arc::clone(&sup);
        status.set_performance_source(Box::new(move || h.performance_stats()));
    }
    refresh_host_bridges(&sup, &live2d_ai_runtime::AppSettings::default());

    let gen_id = sup.register_reload_waiter_for_test();
    // stop 已置位（生产：begin_shutdown 在回收前调用）。
    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let weak = Arc::downgrade(&sup);
    let queued = on_reload_timeout(gen_id, Arc::clone(&sup), Arc::clone(&status), stopped);
    assert_eq!(queued, ApplyStatus::Queued);
    std::thread::sleep(std::time::Duration::from_millis(200));

    // 即使之后 reload 真的成功（强引用让 supervisor 仍活着），也不得收口。
    sup.reload();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while sup.reload_completed_generation() < gen_id {
        assert!(std::time::Instant::now() < deadline, "reload 未完成");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(
        status.settings_snapshot().persona.system_prompt,
        "X",
        "stop 后不得安装 Status"
    );
    assert_eq!(
        FOLLOWUP_SETTLED.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "stop 后不得收口（不装 Status、不刷 HOST）"
    );
    assert!(
        weak.upgrade().is_some(),
        "前提：生产强引用仍让 supervisor 活着——stop 不能只靠 Weak"
    );
    drop(sup);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 同一代重复 queued：只允许一个 follow-up（去重），只刷一次 HOST。
#[test]
fn duplicate_timeouts_for_same_generation_are_deduplicated() {
    let _guard = crate::test_globals::lock();
    FOLLOWUP_SETTLED.store(0, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("l2d-settle-dup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("live2d-ai.toml");
    write_cfg(&path, "B", false);
    let status = pristine_status(&path, "X");
    let sup = test_handle_at(&path.to_string_lossy());

    let gen_id = sup.register_reload_waiter_for_test();
    let _ = run_followup(gen_id, Arc::clone(&sup), Arc::clone(&status));
    let _ = run_followup(gen_id, Arc::clone(&sup), Arc::clone(&status));
    sup.reload();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while status.settings_snapshot().persona.system_prompt != "B" {
        assert!(std::time::Instant::now() < deadline, "未收口");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // install 先装 Status 再刷 HOST：等 HOST 计数到位再断言（避免收口中途读）。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while FOLLOWUP_SETTLED.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        assert!(std::time::Instant::now() < deadline, "follow-up 未收口");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // 再等一小段，确认没有**第二次**刷新。
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert_eq!(
        FOLLOWUP_SETTLED.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "同代重复 queued 只能收口一次"
    );
    drop(sup);
    let _ = std::fs::remove_dir_all(&dir);
}
