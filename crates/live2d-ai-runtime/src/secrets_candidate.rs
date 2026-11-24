//! `.env` 候选快照（M1R4R，从 `secrets.rs` 拆出以守住 ≤500 行棘轮）。
//!
//! 热重载的硬要求：新密钥快照只能在「引擎确实用上了这一代配置」之后才对
//! 外可见。`rebuild_engine_from_config` 先用候选读盘 + [`lookup_with`] 解析，
//! client 构造成功后才 [`commit_snapshot`]；失败时全局快照仍是旧一代。

use std::collections::BTreeMap;
use std::path::Path;

use crate::secrets::{SNAPSHOT, env_file_path, parse};

/// 读盘成**候选**快照（不提交）。
pub fn read_snapshot_from_disk() -> Result<BTreeMap<String, String>, String> {
    read_snapshot_from_path(&env_file_path())
}

pub(crate) fn read_snapshot_from_path(path: &Path) -> Result<BTreeMap<String, String>, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(parse(&t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(format!("读取 {} 失败: {e}", path.display())),
    }
}

/// 用候选快照解析密钥（候选 `.env` > 进程环境）。
pub fn lookup_with(snapshot: &BTreeMap<String, String>, name: &str) -> Option<String> {
    snapshot
        .get(name)
        .filter(|v| !v.is_empty())
        .cloned()
        .or_else(|| std::env::var(name).ok().filter(|v| !v.is_empty()))
}

/// 提交候选快照（引擎装配成功后；此后 `secrets::lookup` 才看到新 key）。
pub fn commit_snapshot(map: BTreeMap<String, String>) {
    if let Ok(mut g) = SNAPSHOT.write() {
        *g = Some(map);
    }
}
