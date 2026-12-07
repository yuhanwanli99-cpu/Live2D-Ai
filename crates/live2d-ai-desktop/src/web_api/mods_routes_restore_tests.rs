use super::{resume_discovered_at, tests_support::dummy_ctx};
use crate::web_api::security::SecurityContext;
use std::os::unix::fs::PermissionsExt;
use std::{fs, process};

#[test]
fn host_restores_only_previously_enabled_folder_packages() {
    let _serial = crate::mod_external::test_serial_guard();
    let root = std::env::temp_dir().join(format!("l2d-mod-restore-{}", process::id()));
    fs::create_dir(&root).expect("test directory");
    let package_root = root.join("mods");
    for id in ["restore-enabled", "restore-disabled", "restore-new"] {
        let dir = package_root.join(id);
        fs::create_dir_all(&dir).expect("test package directory");
        fs::write(
            dir.join("mod.toml"),
            format!(
                "schema = 2\nid = \"{id}\"\nname = \"{id}\"\nversion = \"1.0.0\"\n\
                 api_version = 1\nkind = \"process\"\nentry = \"run.sh\"\nprotocol = \"1\"\n",
            ),
        )
        .expect("test manifest");
        let entry = dir.join("run.sh");
        fs::write(&entry, "#!/bin/sh\nprintf 'READY\\n'\nexec sleep 30\n").expect("test entry");
        fs::set_permissions(&entry, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let manifest_path = root.join("mods.json");
    let original =
        r#"{"mods":{"restore-enabled":{"enabled":true},"restore-disabled":{"enabled":false}}}"#;
    fs::write(&manifest_path, original).expect("saved selection");
    let ctx = dummy_ctx(SecurityContext::new(18099, false));
    *ctx.mod_registry.lock().unwrap() =
        crate::mod_registry::ModRegistry::new(&[], &serde_json::json!({}))
            .with_manifest_path(manifest_path.clone());

    resume_discovered_at(&ctx, &[package_root]);
    let restored = crate::mod_external::proc_alive("restore-enabled");
    let disabled = crate::mod_external::proc_alive("restore-disabled");
    let new = crate::mod_external::proc_alive("restore-new");
    let _ = crate::mod_external::stop_installed("restore-enabled");
    let _ = crate::mod_external::stop_installed("restore-disabled");
    let _ = crate::mod_external::stop_installed("restore-new");
    let after = fs::read_to_string(&manifest_path).expect("kept manifest");
    fs::remove_dir_all(&root).expect("clean fixture");

    assert_eq!(restored, Some(true));
    assert!(disabled.is_none());
    assert!(new.is_none());
    assert_eq!(after, original);
}
