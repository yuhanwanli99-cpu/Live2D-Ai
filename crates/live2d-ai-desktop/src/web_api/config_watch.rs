//! 文件监听器的 `post_reload` 钩子（2026-11-22 从 `cli_entry.rs` 拆出）。
//!
//! 拆出原因：`cli_entry.rs` 触到「单文件 ≤1000 行」硬门禁；本函数是纯副作用
//! 编排（设置快照 + 密钥快照 + 无 supervisor 时的 error 帧），与启动流程无耦合。
//!
//! 生产装配仍只有 `cli_entry::run_web_mode` 这一条路径；`tests_reload` 直接
//! 构造本函数断言实际广播的帧原文。

use std::sync::Arc;

use crate::supervisor::SupervisorHandle;
use crate::web_api::app_routes::StatusContext;
use crate::web_api::ws;

/// 文件监听器的 `post_reload` 钩子（外部手改 `live2d-ai.toml` / `.env` 之后的副作用）。
///
/// 抽成普通函数是为了**可单测**（`web_api::tests_reload` 直接构造它并断言实际
/// 广播的帧原文），生产装配仍只有这一条路径。
///
/// 做三件事（顺序即生产行为）：
/// 1. 刷新 `StatusContext` 的设置快照（解析失败保留旧快照并返回 `Err`）；
/// 2. **无 supervisor** 且解析失败 → 广播既有 `error` 帧（S-007：没有 supervisor
///    时 `apply_reload` 那条出口不存在，界面此前完全没有提示）；有 supervisor
///    时**不**广播——那条失败由 `supervisor::reload::apply_reload` 统一投影，
///    两处都发会让界面出现两条重复横幅；
/// 3. 刷新 `.env` 密钥快照（rc.2：密钥真源被手改后必须生效）。
///
/// `had_supervisor` 是**本次事件发生时**槽位里是否真有 supervisor（由
/// `file_watcher::on_config_changed` 现取后传入），不是启动时的静态值。
pub(crate) fn config_watch_post_reload(
    status: Arc<StatusContext>,
    config_path: String,
    broadcaster: ws::Broadcaster,
) -> crate::web_api::file_watcher::PostReloadHook {
    Box::new(move |sup: Option<&Arc<SupervisorHandle>>| {
        // reload 路径：直接安装**引擎刚用上的那份**解析结果（同源、不可能失败）。
        let from_reload = sup.and_then(|s| s.last_reloaded_settings());
        let used_reload = from_reload.is_some();
        let had_supervisor = sup.is_some();
        let settings_result = match from_reload {
            Some(settings) => {
                status.install_from_reload(settings);
                Ok(())
            }
            None => match status.refresh_from_disk(&config_path) {
                Ok(()) => {
                    tracing::info!(path = %config_path, "外部修改已同步进设置快照");
                    Ok(())
                }
                Err(e) => {
                    if had_supervisor {
                        // 有 supervisor：失败帧由 apply_reload 发（同一个 code），
                        // 这里只留 debug——否则界面会出现两条一样的横幅。
                        tracing::debug!(
                            path = %config_path,
                            error = %e,
                            "手改配置解析失败；error 帧由 supervisor 的 apply_reload 分支发出"
                        );
                    } else {
                        // 无 supervisor：apply_reload 不会跑，这条失败没有任何出口。
                        // 投影**同一个** AppEvent（同 code / stage / hint），前端既有
                        // 错误横幅因此照常出现（不新增 WS 帧类型、不改 Dart）。
                        tracing::error!(
                            path = %config_path,
                            error = %e,
                            code = "config_reload_failed",
                            "手改配置解析失败且当前没有 supervisor——保留旧快照，广播 error 帧"
                        );
                        let event = crate::app_event::AppEvent::Error(
                            crate::app_event::AppErrorEvent::config_reload_failed(format!(
                                "配置已保存到磁盘，但引擎没能用上它：{e}"
                            )),
                        );
                        if let Some(frame) = ws::app_event_to_ws_frame(&event) {
                            broadcaster.broadcast(&frame.to_string());
                        }
                    }
                    Err(e)
                }
            },
        };
        // M1R4R：密钥快照的刷新结果也是**真实结果**——它是宿主桥（ASR key）
        // 与引擎解析共用的同一份快照；失败时整代不算生效（调用方据此不刷桥）。
        let secrets_result = if used_reload {
            // 候选快照已在引擎装配成功时提交；再读盘会拿到更新的一代。
            Ok(())
        } else {
            match live2d_ai_runtime::secrets::refresh_from_disk() {
                Ok(n) => {
                    tracing::info!(keys = n, "外部修改已同步进密钥快照");
                    Ok(())
                }
                Err(e) => {
                    tracing::warn!(error = %e, "密钥快照刷新失败（沿用旧快照）");
                    Err(format!("刷新 .env 密钥快照失败: {e}"))
                }
            }
        };
        settings_result.and(secrets_result)
    })
}
