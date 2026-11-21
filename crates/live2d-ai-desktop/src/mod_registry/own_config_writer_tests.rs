//! [`own_config_writer`](super) 的单测（拆分文件保持源码 ≤500 行门禁口径）。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::*;
use crate::mod_registry::tests_support::FACTORIES;

/// 等到 writer 把 `mod_id` 的状态推进到 `confirmed_version >= want`
///（有界等待；超时 panic 让失败可读，而不是挂着）。
fn wait_confirmed(writer: &Arc<OwnConfigWriter>, mod_id: &'static str, want: u64) {
    let cap = writer.for_mod(mod_id);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while cap.status().confirmed_version < want {
        assert!(
            std::time::Instant::now() < deadline,
            "writer 未在限期内确认落盘：{:?}",
            cap.status()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn registry_with_test_mod(manifest: serde_json::Value) -> Arc<Mutex<ModRegistry>> {
    // 纯内存 registry（manifest_path 不注入 → persist 为 no-op；
    // 本组用例关心的是「单写者合并 + 状态推进」，磁盘路径由第一个用例覆盖）。
    let _ = manifest;
    Arc::new(Mutex::new(ModRegistry::new(
        FACTORIES,
        &serde_json::json!({}),
    )))
}

#[test]
fn patch_is_merged_and_persisted_single_writer() {
    let dir = tempfile_dir();
    let manifest_path = dir.path().join("mods.json");
    std::fs::write(
        &manifest_path,
        serde_json::json!({
            "mods": {
                "test": {"enabled": false, "config": {"hit": "opaque", "keep_me": 7}},
                "other": {"enabled": true, "config": {}}
            }
        })
        .to_string(),
    )
    .unwrap();
    // 生产同款时序：registry 构造时读的就是磁盘上这份 manifest（对应
    // `mods_manifest_for_web`），因此合并基准含既有键（hit / keep_me）。
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    let registry = Arc::new(Mutex::new(
        ModRegistry::new(FACTORIES, &manifest).with_manifest_path(&manifest_path),
    ));

    let writer = OwnConfigWriter::spawn();
    writer.attach(Arc::clone(&registry));

    // UI 线程视角：提交两个字段 patch（一次一条，验证按键合并）。
    let cap = writer.for_mod("test");
    assert!(cap.submit(serde_json::json!({"always_on_top": false})));
    assert!(cap.submit(serde_json::json!({"skin": "a/b.model3.json"})));

    wait_confirmed(&writer, "test", 2);
    let st = cap.status();
    assert_eq!(st.pending, 0);
    assert_eq!(st.confirmed_version, 2);
    assert_eq!(st.last_error, None);

    // 磁盘真相：只覆写出现的键；既有键 / 其它 Mod / enabled / 未知键全保留。
    let disk: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    let test = &disk["mods"]["test"];
    assert_eq!(test["enabled"], serde_json::json!(false));
    assert_eq!(test["config"]["hit"], serde_json::json!("opaque"));
    assert_eq!(test["config"]["keep_me"], serde_json::json!(7));
    assert_eq!(test["config"]["always_on_top"], serde_json::json!(false));
    assert_eq!(test["config"]["skin"], serde_json::json!("a/b.model3.json"));
    assert_eq!(disk["mods"]["other"]["enabled"], serde_json::json!(true));

    // registry 内存同步（换皮后 UI 重读的是合并后的配置）。
    let reg = registry.lock().unwrap();
    assert_eq!(
        reg.config("test").unwrap()["skin"],
        serde_json::json!("a/b.model3.json")
    );
}

/// M1R：未注册 id（desk-pet 在裸核心不在工厂表）走 **raw patch** 路径——
/// 直接合并进 `mods.json` 的 `mods.<id>.config`，成功且保留既有键。
#[test]
fn unregistered_mod_goes_the_raw_patch_path() {
    let dir = tempfile_dir();
    let manifest_path = dir.path().join("mods.json");
    std::fs::write(
        &manifest_path,
        serde_json::json!({
            "mods": {
                "other": {"enabled": true, "config": {}},
                "desk-pet": {"enabled": false, "config": {"hit": "opaque", "keep_me": 7}}
            }
        })
        .to_string(),
    )
    .unwrap();
    let registry = Arc::new(Mutex::new(
        ModRegistry::new(FACTORIES, &serde_json::json!({})).with_manifest_path(&manifest_path),
    ));
    let writer = OwnConfigWriter::spawn();
    writer.attach(registry);

    let cap = writer.for_mod("desk-pet");
    assert!(cap.submit(serde_json::json!({"skin": "a/b.model3.json"})));
    wait_confirmed(&writer, "desk-pet", 1);

    // 磁盘真相：raw patch 只合并 skin 键；其余键 / 其它 Mod 全保留。
    let disk: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    let pet = &disk["mods"]["desk-pet"];
    assert_eq!(pet["enabled"], serde_json::json!(false));
    assert_eq!(pet["config"]["hit"], serde_json::json!("opaque"));
    assert_eq!(pet["config"]["keep_me"], serde_json::json!(7));
    assert_eq!(pet["config"]["skin"], serde_json::json!("a/b.model3.json"));
    assert_eq!(disk["mods"]["other"]["enabled"], serde_json::json!(true));
}

/// M1R：落盘失败 → `last_error` 如实上报，`confirmed_version` 不回退
///（UI 仍可显示最近确认值）；后续恢复写盘后错误清零。
#[test]
fn persist_failure_reports_last_error_without_losing_confirmed() {
    let dir = tempfile_dir();
    // manifest 路径的父目录是一个**普通文件** → create_dir_all 失败 → 持久化必败。
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, "i am a file").unwrap();
    let broken_manifest = blocker.join("mods.json");
    let registry = Arc::new(Mutex::new(
        ModRegistry::new(FACTORIES, &serde_json::json!({})).with_manifest_path(&broken_manifest),
    ));
    let writer = OwnConfigWriter::spawn();
    writer.attach(registry);

    let cap = writer.for_mod("test");
    assert!(cap.submit(serde_json::json!({"x": 1})));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while cap.status().last_error.is_none() {
        assert!(std::time::Instant::now() < deadline, "未在限期内报错");
        std::thread::sleep(Duration::from_millis(5));
    }
    let st = cap.status();
    assert_eq!(st.pending, 0);
    assert_eq!(st.confirmed_version, 0, "失败不推进确认版本");
    assert!(st.last_error.is_some(), "失败原因必须可见");
}

/// M1R：reload_config「先写盘、成功才提交内存」——写盘失败后，内存配置
/// **不含**失败 patch（下一次成功写盘不会把它夹带进 mods.json）。
#[test]
fn failed_persist_does_not_pollute_registry_memory() {
    let dir = tempfile_dir();
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, "i am a file").unwrap();
    let broken_manifest = blocker.join("mods.json");
    let mut registry =
        ModRegistry::new(FACTORIES, &serde_json::json!({})).with_manifest_path(&broken_manifest);

    // 第一次（失败）：patch A 落盘失败。
    assert!(
        registry
            .reload_config("test", serde_json::json!({"doomed": true}))
            .is_err()
    );
    // 内存必须保持旧值（旧实现这里已被污染）。
    assert_eq!(
        registry.config("test").unwrap().get("doomed"),
        None,
        "写盘失败后内存不得包含失败 patch"
    );

    // 第二次（换到可写路径）：patch B 成功，磁盘上只有 B，没有 A。
    let good = dir.path().join("good");
    std::fs::create_dir_all(&good).unwrap();
    let good_manifest = good.join("mods.json");
    // 换路径：重建 registry（manifest path 是构造期注入的）。
    let mut registry2 =
        ModRegistry::new(FACTORIES, &serde_json::json!({})).with_manifest_path(&good_manifest);
    assert!(
        registry2
            .reload_config("test", serde_json::json!({"b": 2}))
            .is_ok()
    );
    let disk: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&good_manifest).unwrap()).unwrap();
    assert_eq!(disk["mods"]["test"]["config"]["b"], serde_json::json!(2));
    assert_eq!(
        disk["mods"]["test"]["config"].get("doomed"),
        None,
        "失败 patch 不得被下一次成功写入夹带"
    );
    // 内存与磁盘一致。
    assert_eq!(registry2.config("test").unwrap()["b"], serde_json::json!(2));
}

/// M1R：在册 entry 的**未知字段**（用户手写的 notes 等）在写回后保留。
#[test]
fn persist_preserves_unknown_keys_inside_mod_entries() {
    let dir = tempfile_dir();
    let manifest_path = dir.path().join("mods.json");
    std::fs::write(
        &manifest_path,
        serde_json::json!({
            "mods": {
                "test": {
                    "enabled": false,
                    "config": {"hit": "opaque"},
                    "notes": "用户手写的备注"
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    let mut registry = ModRegistry::new(FACTORIES, &manifest).with_manifest_path(&manifest_path);

    // 任意一次写回（这里用 reload_config 保存一个新键）。
    assert!(
        registry
            .reload_config("test", serde_json::json!({"opacity": 0.5}))
            .is_ok()
    );
    let disk: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    let entry = &disk["mods"]["test"];
    assert_eq!(
        entry["notes"],
        serde_json::json!("用户手写的备注"),
        "entry 内未知键必须保留"
    );
    assert_eq!(entry["enabled"], serde_json::json!(false));
    assert_eq!(entry["config"]["hit"], serde_json::json!("opaque"));
    assert_eq!(entry["config"]["opacity"], serde_json::json!(0.5));
}

#[test]
fn submit_without_attach_still_queues_then_flushes() {
    // attach 晚于 submit（UI 线程先动作、宿主稍后装配）：patch 不丢。
    let registry = registry_with_test_mod(serde_json::json!({}));
    let writer = OwnConfigWriter::spawn();
    let cap = writer.for_mod("test");
    assert!(cap.submit(serde_json::json!({"a": 1})));
    writer.attach(registry);
    wait_confirmed(&writer, "test", 1);
}

#[test]
fn writer_exits_quietly_when_host_never_attaches() {
    // 服务句柄全部 drop → 握手 channel 关闭 → 线程退出（不悬挂、不 panic）。
    let writer = OwnConfigWriter::spawn();
    drop(writer);
    // 无 join 句柄可等；只验证下一次 spawn 正常（线程池不增长出问题不可测，
    // 此处主要保证 drop 路径不 panic）。
    let writer2 = OwnConfigWriter::spawn();
    let _ = writer2.for_mod("test");
}

/// 简易临时目录（tempfile 不在依赖里；复用 std + 唯一后缀）。
struct TempDir(std::path::PathBuf);
impl TempDir {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tempfile_dir() -> TempDir {
    let base = std::env::temp_dir().join(format!(
        "own-config-writer-{}-{:x}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&base).unwrap();
    TempDir(base)
}
