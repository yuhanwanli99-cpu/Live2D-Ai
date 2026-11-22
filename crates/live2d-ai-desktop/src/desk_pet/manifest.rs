//! rc.2：`mods.json` 的 `mods.desk-pet.config` 读取，以及「要不要开窗」的判定。
//!
//! 本模块**不引用 Mod crate**：缺省二进制工厂数是 0，没有这个运行时，也必须能编译。
//! 它只看三件事——
//! 1. 命令行是否要窗（`--desk-pet`）；
//! 2. 本进程 `AVAILABLE_MOD_FACTORIES` 里有没有 id = `desk-pet`；
//! 3. manifest 里 `mods.desk-pet.enabled` 是否为真。
//!
//! 失败语义：文件不存在 / 读失败 / 坏 JSON / 缺 id / 缺 config / 类型不对——一律
//! 当「没有这段配置」，由 `PetConfig` 逐字段回落合同缺省；**永不 Err、永不 panic**
//! （它跑在启动路径上，坏 manifest 不该拦住宿主启动）。
//!
//! 窗相关的行为（Win32 / 渲染 / 命中）一概不在这里。

use std::path::Path;

use serde_json::Value;

use super::config::PetConfig;

/// 本 Mod 的稳定 id（与 Mod 仓库 `live2d-ai-mod-desk-pet` 的 `DESCRIPTOR.id` 一致）。
pub const DESK_PET_ID: &str = "desk-pet";

/// 读 manifest 文件；任何毛病都退化成空对象（= 全缺省）。
pub fn read_manifest(path: &Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| serde_json::json!({}))
}

/// `mods.desk-pet.config` → `PetConfig`（缺键 / 坏值由 `PetConfig::from_json` 逐字段回落）。
pub fn config_from_manifest(manifest: &Value) -> PetConfig {
    manifest
        .get("mods")
        .and_then(|mods| mods.get(DESK_PET_ID))
        .and_then(|entry| entry.get("config"))
        .map(PetConfig::from_json)
        .unwrap_or_default()
}

/// 把当前宠物配置写回 `mods.desk-pet.config`，其它键保留。
/// 返回 `false` = 提交被拒（writer 队列满/关闭）——**未写盘**，调用方必须
/// 上报（UI 提示保存失败），不得静默当成功。
///
/// **M1R 单写者**：生产路径（cli_entry 已装全局 OwnConfigWriter）一律
/// **入队**，由宿主后台线程合并 + 原子写盘——本函数不再直写 mods.json。
/// 直写曾是第二个写者：与 `ModRegistry::persist_manifest` 并行读改写同一份
/// 文件，互相回滚对方的修改、丢未知键。
///
/// **M1R2 三分态**：全局 writer **未安装**（单测 / 非 web 上下文）才回退
/// 直写；**队列满 / writer 已关闭**是故障，必须报错——回退直写等于把
/// 双写者从后门放回来。
pub fn save_config(path: &Path, config: &PetConfig) -> bool {
    let patch = serde_json::json!({
        "hit": config.hit.as_str(),
        "opacity": config.opacity,
        "always_on_top": config.always_on_top,
        "height_ratio": config.height_ratio,
    });
    match crate::mod_registry::submit_global(DESK_PET_ID, patch) {
        crate::mod_registry::GlobalSubmit::Queued => return true, // 单写者线程会合并 + 原子写盘。
        crate::mod_registry::GlobalSubmit::Rejected => return false, // 故障：不回退直写。
        crate::mod_registry::GlobalSubmit::NotInstalled => {}     // 单测回退直写（下方）。
    }
    let mut root = read_manifest(path);
    if !root.is_object() {
        root = serde_json::json!({});
    }
    let mut mods = root
        .get("mods")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    if !mods.is_object() {
        mods = serde_json::json!({});
    }
    let mut pet = mods
        .get(DESK_PET_ID)
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    if !pet.is_object() {
        pet = serde_json::json!({});
    }
    let mut cfg = pet
        .get("config")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    if !cfg.is_object() {
        cfg = serde_json::json!({});
    }
    if let Some(object) = cfg.as_object_mut() {
        object.insert("hit".to_string(), serde_json::json!(config.hit.as_str()));
        object.insert("opacity".to_string(), serde_json::json!(config.opacity));
        object.insert(
            "always_on_top".to_string(),
            serde_json::json!(config.always_on_top),
        );
        object.insert(
            "height_ratio".to_string(),
            serde_json::json!(config.height_ratio),
        );
    }
    if let Some(pet_object) = pet.as_object_mut() {
        pet_object.insert("config".to_string(), cfg);
    }
    if let Some(mods_object) = mods.as_object_mut() {
        mods_object.insert(DESK_PET_ID.to_string(), pet);
    }
    if let Some(root_object) = root.as_object_mut() {
        root_object.insert("mods".to_string(), mods);
    }
    if let Ok(text) = serde_json::to_string_pretty(&root) {
        let _ = std::fs::write(path, text);
    }
    true
}

/// 拿到 `mods.desk-pet.config` 的可变对象（缺级就补 `{}`，坏类型就地修好）。
fn config_object_mut(root: &mut Value) -> Option<&mut serde_json::Map<String, Value>> {
    if !root.is_object() {
        *root = serde_json::json!({});
    }
    let mods = root
        .as_object_mut()?
        .entry("mods")
        .or_insert_with(|| serde_json::json!({}));
    if !mods.is_object() {
        *mods = serde_json::json!({});
    }
    let pet = mods
        .as_object_mut()?
        .entry(DESK_PET_ID)
        .or_insert_with(|| serde_json::json!({}));
    if !pet.is_object() {
        *pet = serde_json::json!({});
    }
    let config = pet
        .as_object_mut()?
        .entry("config")
        .or_insert_with(|| serde_json::json!({}));
    if !config.is_object() {
        *config = serde_json::json!({});
    }
    config.as_object_mut()
}

/// 读 `mods.desk-pet.config.skin`（缺键 / 坏类型 / 空串 → `None` = 出厂 bai）。
pub fn skin_from_manifest(manifest: &Value) -> Option<String> {
    manifest
        .get("mods")
        .and_then(|mods| mods.get(DESK_PET_ID))
        .and_then(|pet| pet.get("config"))
        .and_then(|cfg| cfg.get("skin"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// 只写当前皮肤；`save_config` 的 4 个键与任何其它键一字不动。
/// 返回 `false` = 提交被拒（writer 队列满/关闭）——**未写盘**，调用方必须
/// 上报，不得静默当成功。
///
/// **M1R 单写者**：同 [`save_config`]——生产路径经全局 OwnConfigWriter
/// 入队，不再直写 mods.json；未安装时回退直写（单测），队列满/关闭则
/// 报错（M1R2：不回退直写）。
pub fn save_skin(path: &Path, skin_rel: &str) -> bool {
    match crate::mod_registry::submit_global(DESK_PET_ID, serde_json::json!({ "skin": skin_rel })) {
        crate::mod_registry::GlobalSubmit::Queued => return true, // 已入队：单写者线程会落盘。
        crate::mod_registry::GlobalSubmit::Rejected => return false, // 故障：不回退直写。
        crate::mod_registry::GlobalSubmit::NotInstalled => {}     // 单测回退直写（下方）。
    }
    let mut root = read_manifest(path);
    if let Some(object) = config_object_mut(&mut root) {
        object.insert("skin".to_string(), serde_json::json!(skin_rel));
    }
    if let Ok(text) = serde_json::to_string_pretty(&root) {
        let _ = std::fs::write(path, text);
    }
    true
}

/// manifest 里 `mods.desk-pet.enabled` 是否为真（缺 id / 类型不对 → false）。
pub fn manifest_enabled(manifest: &Value) -> bool {
    manifest
        .get("mods")
        .and_then(|mods| mods.get(DESK_PET_ID))
        .and_then(|entry| entry.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// 开窗判定：命令行优先；否则要求「工厂里有 `desk-pet`」且「manifest enabled 为真」。
///
/// - 工厂为 0（缺省二进制）时，只有命令行能开窗；
/// - 命令行优先于 `enabled: false`（`enabled` 管的是启用，不是「命令行违不违规」）。
pub fn should_open(cli_requested: bool, factory_ids: &[&str], manifest: &Value) -> bool {
    cli_requested || (factory_ids.contains(&DESK_PET_ID) && manifest_enabled(manifest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk_pet::config::{HEIGHT_RATIO_MIN, HitMode, OPACITY_MAX};
    use serde_json::json;

    #[test]
    fn read_manifest_falls_back_on_missing_file_and_bad_json() {
        let dir = std::env::temp_dir().join(format!("desk-pet-manifest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let missing = dir.join("missing.json");
        assert_eq!(read_manifest(&missing), json!({}), "文件不存在 → 空对象");
        let bad = dir.join("bad.json");
        std::fs::write(&bad, "{ 这不是 JSON").expect("写坏文件");
        assert_eq!(read_manifest(&bad), json!({}), "坏 JSON → 空对象");
        assert_eq!(
            config_from_manifest(&read_manifest(&bad)),
            PetConfig::default(),
            "坏 JSON 的配置 = 合同缺省"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn config_falls_back_when_id_or_config_is_missing_or_wrong_typed() {
        for manifest in [
            json!({}),
            json!({"mods": {}}),
            json!({"mods": {"other": {"enabled": true, "config": {"hit": "through"}}}}),
            json!({"mods": {"desk-pet": {"enabled": true}}}),
            json!({"mods": {"desk-pet": {"config": null}}}),
            json!({"mods": {"desk-pet": {"config": [1, 2, 3]}}}),
            json!(null),
            json!([]),
        ] {
            assert_eq!(
                config_from_manifest(&manifest),
                PetConfig::default(),
                "{manifest}"
            );
        }
    }

    #[test]
    fn config_parses_fields_with_petconfig_fallbacks() {
        let manifest = json!({"mods": {"desk-pet": {"config": {
            "hit": "through",
            "opacity": 0.5,
            "always_on_top": false,
            "height_ratio": 0.4,
        }}}});
        let config = config_from_manifest(&manifest);
        assert_eq!(config.hit, HitMode::Through);
        assert_eq!(config.opacity, 0.5);
        assert!(!config.always_on_top);
        assert_eq!(config.height_ratio, 0.4);

        // 坏 hit（未知字符串）回落 opaque；越界 opacity/height_ratio 钳到边界，
        // 互不影响（这就是 PetConfig::from_json 的逐字段语义）。
        let bad = json!({"mods": {"desk-pet": {"config": {
            "hit": "click",
            "opacity": 9.0,
            "height_ratio": 0.01,
        }}}});
        let config = config_from_manifest(&bad);
        assert_eq!(config.hit, HitMode::Opaque);
        assert_eq!(config.opacity, OPACITY_MAX);
        assert_eq!(config.height_ratio, HEIGHT_RATIO_MIN);
    }

    #[test]
    fn cli_opens_even_with_empty_factory_and_enabled_false() {
        assert!(should_open(true, &[], &json!({})), "命令行是第一条通路");
        assert!(!should_open(false, &[], &json!({})), "两条都不满足 → 不开");
        assert!(
            should_open(
                true,
                &[],
                &json!({"mods": {"desk-pet": {"enabled": false}}})
            ),
            "命令行优先于 enabled: false"
        );
    }

    #[test]
    fn mounted_factory_requires_manifest_enabled() {
        let enabled = json!({"mods": {"desk-pet": {"enabled": true, "config": {}}}});
        let disabled = json!({"mods": {"desk-pet": {"enabled": false}}});
        let no_id = json!({"mods": {"other": {"enabled": true}}});
        let bad_bool = json!({"mods": {"desk-pet": {"enabled": "true"}}});
        assert!(should_open(false, &["desk-pet"], &enabled));
        assert!(should_open(false, &["other", "desk-pet"], &enabled));
        assert!(
            !should_open(false, &["other"], &enabled),
            "工厂里没有 → 不开"
        );
        assert!(
            !should_open(false, &[], &enabled),
            "工厂 0 时 enabled 不参与"
        );
        assert!(!should_open(false, &["desk-pet"], &disabled));
        assert!(!should_open(false, &["desk-pet"], &no_id));
        assert!(!should_open(false, &["desk-pet"], &bad_bool));
    }

    #[test]
    fn skin_key_reads_and_falls_back_independently_of_the_four_config_keys() {
        let with_skin = json!({"mods": {"desk-pet": {"config": {
            "hit": "through", "skin": "neko/runtime/neko.model3.json"
        }}}});
        assert_eq!(
            skin_from_manifest(&with_skin),
            Some("neko/runtime/neko.model3.json".to_string())
        );
        for bad in [
            json!({}),
            json!({"mods": {"desk-pet": {"config": {}}}}),
            json!({"mods": {"desk-pet": {"config": {"skin": ""}}}}),
            json!({"mods": {"desk-pet": {"config": {"skin": 7}}}}),
        ] {
            assert_eq!(skin_from_manifest(&bad), None, "{bad}");
        }
    }

    #[test]
    fn save_skin_preserves_other_keys_and_round_trips() {
        // 未装全局 writer → 走直写回退（本用例锁的就是这条回退路径）。
        // M1R3：与「安装后拒绝」用例共享 crate 全局测试锁（GLOBAL_WRITER
        // 是进程级状态）。
        let _gate = crate::test_globals::lock();
        let dir = std::env::temp_dir().join(format!("desk-pet-skin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let path = dir.join("mods.json");
        std::fs::write(
            &path,
            r#"{"mods":{"desk-pet":{"enabled":false,"config":{"always_on_top":true,"hit":"opaque"}}},"other":42}"#,
        )
        .expect("写初始 manifest");
        save_skin(&path, "bai/runtime/bai.model3.json");
        let saved = read_manifest(&path);
        assert_eq!(
            skin_from_manifest(&saved).as_deref(),
            Some("bai/runtime/bai.model3.json")
        );
        assert_eq!(saved["mods"]["desk-pet"]["config"]["always_on_top"], true);
        assert_eq!(saved["mods"]["desk-pet"]["config"]["hit"], "opaque");
        assert_eq!(saved["mods"]["desk-pet"]["enabled"], false);
        assert_eq!(saved["other"], 42);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// M1R2：writer **队列满 / 已关闭**（M1R3 起含单在飞拒绝）时保存必须
    /// 报错（返回 false）且**不得回退直写**——直写会把双写者（UI 线程读改
    /// 写 vs 后台 writer）从后门放回来。与 `save_skin_preserves_other_keys`
    /// 共享 crate 全局测试锁（本用例会临时安装全局 writer）。
    #[test]
    fn save_rejected_when_writer_queue_full_does_not_fall_back_to_direct_write() {
        let _gate = crate::test_globals::lock();
        let dir = std::env::temp_dir().join(format!(
            "desk-pet-reject-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let path = dir.join("mods.json");
        let initial =
            r#"{"mods":{"desk-pet":{"enabled":false,"config":{"hit":"opaque"}}},"other":42}"#;
        std::fs::write(&path, initial).expect("写初始 manifest");

        // 安装全局 writer（Weak 槽：本地句柄必须活着）且**不 attach**（线程
        // 停在握手）。单在飞（M1R3）下填满 64 容量需要 64 个**不同** Mod 各
        // 一笔（每个 Mod 至多一笔在飞）。
        let writer = crate::mod_registry::OwnConfigWriter::spawn();
        crate::mod_registry::install_global(std::sync::Arc::clone(&writer));
        for i in 0..64u64 {
            let id: &'static str = Box::leak(format!("filler-{i:02}").into_boxed_str());
            assert_eq!(
                crate::mod_registry::submit_global(id, json!({"n": i})),
                crate::mod_registry::GlobalSubmit::Queued,
                "第 {i} 笔（不同 Mod）用来填满队列"
            );
        }

        // 队列满：save_skin / save_config 必须被拒，且磁盘一字节不动。
        assert!(
            !save_skin(&path, "evil/evil.model3.json"),
            "队列满：save_skin 必须报 false"
        );
        assert!(
            !save_config(&path, &crate::desk_pet::config::PetConfig::default()),
            "队列满：save_config 必须报 false"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("回读"),
            initial,
            "被拒时不得回退直写：磁盘必须保持原样"
        );

        // 清理全局状态（后续用例恢复「未安装 → 直写回退」语义）。
        crate::mod_registry::uninstall_global();
        std::fs::remove_dir_all(&dir).ok();
    }
}
