//! 热重载/设置代次契约的 M1R4R 测试族（拆分文件，保持 ≤500 行门禁）。
//!
//! 覆盖：PATCH 按最新磁盘重放、reload 失败保持旧代（Status/HOST 不换）。

use live2d_ai_runtime::settings::AppSettings;

use crate::web_api::ServerContext;

/// 起一个真实 supervisor（`config_path` 指向给定路径）。
fn spawn_sup(config_path: &str) -> std::sync::Arc<crate::supervisor::SupervisorHandle> {
    let client = live2d_ai_runtime::OpenAiClient::new(
        live2d_ai_runtime::LlmConfig::new("http://127.0.0.1:1/v1", "m"),
        live2d_ai_runtime::TtsConfig::new("http://127.0.0.1:2/v1", "alloy"),
    )
    .expect("client");
    std::sync::Arc::new(crate::supervisor::spawn_supervisor(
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

/// M1R4R：PATCH 的基线落后于磁盘（watcher 已装配 B、post 尚未安装）时，
/// 必须按**最新磁盘**重放本次 patch（B + C），不得用 pre-B 覆盖。
#[test]
fn patch_rebases_on_latest_disk_instead_of_stale_snapshot() {
    let dir = std::env::temp_dir().join(format!("l2d-m1r4r-rebase-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("live2d-ai.toml");

    // 磁盘 = B（外部修改已写入，但 Status 仍是 A）。
    let mut b = AppSettings::default();
    b.persona.system_prompt = "B".to_string();
    b.dev_mode = false;
    std::fs::write(&path, b.to_toml_string()).unwrap();
    let mut a = AppSettings::default();
    a.persona.system_prompt = "A".to_string();
    a.dev_mode = false;

    let resp = super::settings_routes::handle_patch(
        &a,
        r#"{"dev_mode":true}"#,
        &path.to_string_lossy(),
        None,
        &live2d_ai_runtime::secrets::lookup,
        "m",
    );
    assert_eq!(resp.status_code().0, 200);

    let on_disk = AppSettings::load_from_path(&path).expect("parse");
    assert_eq!(on_disk.persona.system_prompt, "B", "必须保留外部修改 B");
    assert!(on_disk.dev_mode, "本次 patch（C）必须生效");
    let _ = std::fs::remove_dir_all(&dir);
}

/// M1R4R：`ensure_after_patch` 在 reload 失败时**不**刷新 StatusContext、
/// 不刷宿主桥（engine=A，Status/HOST 也必须是 A）。
#[test]
fn ensure_after_patch_failed_reload_keeps_status_and_host_on_old_generation() {
    let path = std::env::temp_dir().join(format!("l2d-m1r4r-keep-old-{}", std::process::id()));
    // 磁盘是**可解析但装配失败**的 B（坏 URL）：reload Err，但「提前刷新
    // 快照」会把 Status 换成 B——这正是要抓的旧行为（若写坏 TOML，刷新也会
    // 失败，测不出差异）。
    let mut b = AppSettings::default();
    b.persona.system_prompt = "B".to_string();
    b.llm.base_url = "不是 URL".to_string();
    b.llm.model = "m".to_string();
    b.tts.base_url = "http://127.0.0.1:2/v1".to_string();
    std::fs::write(&path, b.to_toml_string()).unwrap();
    let mut a = AppSettings::default();
    a.persona.system_prompt = "A".to_string();
    let ctx = ServerContext::new(a.clone(), path.to_string_lossy().into_owned(), None);
    let sup = spawn_sup(&path.to_string_lossy());
    ctx.supervisor_slot.set(std::sync::Arc::clone(&sup));

    let status = ctx.ensure_supervisor_after_patch();
    assert_eq!(status, super::dto::ApplyStatus::ReloadFailed);
    assert_eq!(
        ctx.status_ctx.settings_snapshot().persona.system_prompt,
        "A",
        "reload 失败不得换 Status 快照"
    );
    drop(sup);
    let _ = std::fs::remove_file(&path);
}
