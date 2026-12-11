//! 协调保存的功能包勾选与宿主恢复任务。

#[cfg(any(windows, all(test, unix)))]
use std::path::PathBuf;
use std::sync::Arc;

use crate::folder_spawn::{ReconcileReport, StartFailure};

use super::ServerContext;
#[cfg(any(windows, all(test, unix)))]
use super::mods_routes::lock_registry;

pub(super) fn stop_all(ctx: &ServerContext) {
    let _selection = ctx.folder_processes.lock_selection();
    std::thread::scope(|scope| {
        for id in crate::mod_external::running_ids() {
            scope.spawn(move || {
                crate::mod_external::stop_installed(&id);
            });
        }
        ctx.folder_processes.reconcile(&[]);
        if let Ok(mut registry) = ctx.mod_registry.lock() {
            registry.shutdown_all();
        }
    });
}

pub(super) fn reconcile_discovered(
    ctx: &ServerContext,
    rows: &[crate::mods_scan::DiscoveredMod],
    selected: &[String],
) -> ReconcileReport {
    let mut report = ctx
        .folder_processes
        .reconcile(&desired_spawns(rows, selected));
    let mut protocol_host =
        crate::mod_external::Protocol2Host::new(Arc::clone(&ctx.mod_runtime), ctx.security.port);
    protocol_host.main_stage_lock = std::path::Path::new(&ctx.status_ctx.config_path)
        .parent()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("main-stage.lock"));
    let (started, stopped, failed) =
        crate::mod_external::reconcile_protocol(rows, selected, &protocol_host);
    report.started.extend(started);
    report.stopped.extend(stopped);
    report.failed.extend(
        failed
            .into_iter()
            .map(|(id, reason)| StartFailure { id, reason }),
    );
    report
}

/// Protocol 2 hello needs the same listener, so do not wait for Mod startup
/// on the HTTP accept loop.
#[cfg(windows)]
pub(super) fn resume_discovered_on_start(ctx: &ServerContext) {
    let ctx = ctx.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("mod-restore".into())
        .spawn(move || {
            resume_discovered_at(&ctx, &crate::host_layout::current_mods_scan_roots());
        })
    {
        tracing::warn!(target: "mod", %error, "无法启动功能包恢复任务");
    }
}

#[cfg(any(windows, all(test, unix)))]
pub(super) fn resume_discovered_at(ctx: &ServerContext, roots: &[PathBuf]) {
    let _selection = ctx.folder_processes.lock_selection();
    let (registered, manifest) = {
        let registry = lock_registry(ctx);
        (registry.ids(), registry.manifest_value())
    };
    let Some(options) = manifest["mods"].as_object() else {
        return;
    };
    let selected: Vec<String> = options
        .iter()
        .filter(|(_, slot)| slot["enabled"].as_bool() == Some(true))
        .map(|(id, _)| id.clone())
        .collect();
    if selected.is_empty() || ctx.shutdown.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let rows = crate::mods_scan_multi::scan_across(roots, &registered);
    let restore_id = std::env::var("LIVE2D_AI_LAUNCH_ID")
        .unwrap_or_else(|_| format!("{}-{}", std::process::id(), ctx.security.port));
    for failure in reconcile_discovered(ctx, &rows, &selected).failed {
        if ctx.mod_runtime.blocked_start(&failure.id).is_none() {
            tracing::warn!(target: "mod", %restore_id, mod_id = failure.id, reason = failure.reason, "功能包恢复失败");
        }
    }
}

/// 本次希望运行的文件夹 Mod：可选 + 勾选 + 启动类别。
///
/// `process` 在扫描阶段已归一为 `with_app`；`launcher` 的 `on_demand` 不启动
/// （执行单 §13：只记勾选）。勾选里的未知 / 不可选 id 一律忽略。
fn desired_spawns(
    rows: &[crate::mods_scan::DiscoveredMod],
    selected: &[String],
) -> Vec<crate::folder_spawn::DesiredSpawn> {
    rows.iter()
        .filter(|row| row.selectable)
        .filter(|row| row.protocol.is_empty())
        .filter(|row| selected.iter().any(|id| id == &row.id))
        .filter(|row| row.launch_mode.as_deref() == Some("with_app"))
        .filter_map(|row| {
            Some(crate::folder_spawn::DesiredSpawn {
                id: row.id.clone(),
                dir: row.dir.clone(),
                program: row.program.clone()?,
            })
        })
        .collect()
}
