use std::fs::{self, File};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "l2d-local-mods-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("live2d-ai.toml"), "").unwrap();
        Self(path)
    }

    fn package(&self, id: &str, protocol: &str, has_entry: bool) {
        let path = self.0.join("mods").join(id);
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("mod.toml"),
            format!(
                "schema=2\nid='{id}'\nname='功能包'\nversion='1.0.0'\napi_version=1\nkind='process'\nentry='run.exe'\nprotocol='{protocol}'\n"
            ),
        )
        .unwrap();
        if has_entry {
            fs::write(path.join("run.exe"), []).unwrap();
        }
    }

    fn call(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_live2d-ai-desktop"));
        cmd.current_dir(&self.0)
            .arg("--local-mods")
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn malformed_and_unreadable_manifest_are_never_replaced() {
    let fixture = Fixture::new();
    fixture.package("example", "2", true);
    let path = fixture.0.join("mods.json");
    for content in [
        b"{".as_slice(),
        b"[]",
        b"{\"mods\":null}",
        b"{\"mods\":{\"example\":false}}",
    ] {
        fs::write(&path, content).unwrap();
        let output = fixture.call(&["set", "example", "true"]).output().unwrap();
        assert!(!output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("mods.json"));
        assert_eq!(fs::read(&path).unwrap(), content);
    }
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let output = fixture.call(&["set", "example", "true"]).output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(path.is_dir());
}

#[test]
fn two_processes_merge_distinct_toggles_into_the_latest_document() {
    let fixture = Fixture::new();
    fixture.package("first", "2", true);
    fixture.package("second", "2", true);
    let path = fixture.0.join("mods.json");
    let original = json!({"mods":{
        "first": {"enabled": false, "config":{"skin":"keep"}},
        "second": {"enabled": true, "config":{"name":"keep"}, "note":42},
        "unknown": {"archived":true}
    }, "extra":[1,2]});
    fs::write(&path, original.to_string()).unwrap();

    let lock = fs::OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .open(fixture.0.join("mods.json.lock"))
        .unwrap();
    lock.lock().unwrap();
    let mut first = fixture.call(&["set", "first", "true"]).spawn().unwrap();
    let mut second = fixture.call(&["set", "second", "false"]).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(120));
    assert!(first.try_wait().unwrap().is_none());
    assert!(second.try_wait().unwrap().is_none());
    drop(lock);
    for child in [first, second] {
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let actual: Value = serde_json::from_reader(File::open(path).unwrap()).unwrap();
    let mut expected = original;
    expected["mods"]["first"]["enabled"] = json!(true);
    expected["mods"]["second"]["enabled"] = json!(false);
    assert_eq!(actual, expected);
}

#[test]
fn offline_scan_uses_the_same_validation_and_reports_invalid_rows() {
    let fixture = Fixture::new();
    fixture.package("good", "2", true);
    fixture.package("missing-entry", "2", false);
    fixture.package("bad-protocol", "99", true);
    fs::create_dir_all(fixture.0.join("mods/broken")).unwrap();
    fs::write(fixture.0.join("mods/broken/mod.toml"), "id = [").unwrap();
    let output = fixture.call(&["list"]).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    let rows = value["discovered"].as_array().unwrap();
    assert_eq!(rows.len(), 4, "{rows:?}");
    for row in rows {
        assert_eq!(row["selectable"] == true, row["id"] == "good", "{row:?}");
        assert_eq!(row["reason"].is_null(), row["selectable"] == true);
    }
    assert!(!fixture.0.join("mods.json").exists());
}
