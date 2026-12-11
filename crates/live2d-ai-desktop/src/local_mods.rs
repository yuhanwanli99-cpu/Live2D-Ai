//! 启动器离线功能包：复用宿主的路径、扫描和配置格式。

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub fn manifest_path(config_path: &str) -> io::Result<PathBuf> {
    let dir = Path::new(config_path).parent().unwrap_or(Path::new("."));
    let exe = std::env::current_exe().ok();
    let candidates = crate::host_layout::mods_manifest_candidates(dir, exe.as_deref());
    for path in &candidates {
        match fs::symlink_metadata(path) {
            Ok(_) => return path.canonicalize(),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(at_path(path, err)),
        }
    }
    Ok(candidates[0].clone())
}

/// 宿主在读清单前拿锁，直到停止所有写入才释放。重启替身等待旧宿主交接。
pub fn lock_manifest(path: &Path, timeout: Duration) -> io::Result<File> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".lock");
    lock_file(&path.with_file_name(name), timeout).map_err(|error| at_path(path, error))
}

pub fn lock_file(path: &Path, timeout: Duration) -> io::Result<File> {
    let parent = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(
            parent
                .canonicalize()?
                .join(path.file_name().unwrap_or_default()),
        )?;
    let started = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if started.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "正在使用，稍后重试",
                ));
            }
            Err(TryLockError::Error(err)) => return Err(err),
        }
    }
}

pub fn read_manifest(path: &Path) -> io::Result<Option<Value>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            // 断开的符号链接不是一份可覆盖的空清单。
            match fs::symlink_metadata(path) {
                Err(missing) if missing.kind() == io::ErrorKind::NotFound => return Ok(None),
                _ => return Err(at_path(path, err)),
            }
        }
        Err(err) => return Err(at_path(path, err)),
    };
    let root: Value = serde_json::from_str(&text).map_err(|err| at_path(path, err))?;
    if !root.is_object() || root.get("mods").is_some_and(|mods| !mods.is_object()) {
        return Err(at_path(path, "根节点和 mods 必须是 JSON 对象"));
    }
    Ok(Some(root))
}

pub fn replace_manifest(path: &Path, root: &Value) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let text = serde_json::to_vec_pretty(root)?;
    let (tmp, mut file) = loop {
        let tmp = path.with_extension(format!(
            "json.tmp.{}.{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(at_path(path, err)),
        }
    };
    let result = file.write_all(&text).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(|err| at_path(path, err))
}

fn at_path(path: &Path, error: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{}：{error}", path.display()))
}

fn set_enabled(path: &Path, id: &str, enabled: bool) -> io::Result<()> {
    let _guard = lock_manifest(path, Duration::from_secs(2))?;
    let mut root = read_manifest(path)?.unwrap_or_else(|| json!({}));
    let mods = root
        .as_object_mut()
        .expect("已校验根对象")
        .entry("mods")
        .or_insert_with(|| json!({}));
    let entry = mods
        .as_object_mut()
        .expect("已校验 mods 对象")
        .entry(id)
        .or_insert_with(|| json!({}));
    let entry = entry
        .as_object_mut()
        .ok_or_else(|| at_path(path, format!("{id} 的配置必须是对象")))?;
    if entry.get("enabled").and_then(Value::as_bool) != Some(enabled) {
        entry.insert("enabled".into(), json!(enabled));
        replace_manifest(path, &root)?;
    }
    if read_manifest(path)?.and_then(|root| root["mods"][id]["enabled"].as_bool()) != Some(enabled)
    {
        return Err(at_path(path, format!("{id} 的开关回读不一致")));
    }
    Ok(())
}

pub fn run(args: &[String]) -> io::Result<Value> {
    let config = crate::web_api::cli_entry::config_path_for_web();
    let path = manifest_path(&config)?;
    let registered: Vec<_> = crate::AVAILABLE_MOD_FACTORIES
        .iter()
        .map(|factory| factory.descriptor().id)
        .collect();
    let rows = crate::mods_scan_multi::scan_across(
        &crate::host_layout::current_mods_scan_roots(),
        &registered,
    );
    match args {
        [cmd] if cmd == "list" => {}
        [cmd, id, value] if cmd == "set" && matches!(value.as_str(), "true" | "false") => {
            if !rows.iter().any(|row| row.id == *id && row.selectable) {
                return Err(at_path(&path, format!("{id} 不可用，请刷新包列表")));
            }
            let enabled = value == "true";
            set_enabled(&path, id, enabled)?;
            return Ok(json!({"enabled": enabled, "path": path}));
        }
        _ => return Err(at_path(&path, "无效的离线功能包操作")),
    }
    let root = read_manifest(&path)?.unwrap_or_else(|| json!({"mods": {}}));
    Ok(crate::mods_scan::discovered_json(&rows, &root))
}
