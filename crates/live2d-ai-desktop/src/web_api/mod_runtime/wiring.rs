//! 协议 2 能力的宿主侧装配（S6，2026-11-29）。
//!
//! 从 cli_entry 抽出来的唯一目的：让「把既有宿主接缝包成协议能力」这件事可
//! 单测（给定 ServerContext + 假 OwnConfigWriter 就能验 config.patch 的 2s
//! 等待与失败码映射），且让 cli_entry 只多一行装配调用。
//!
//! # 能力来源（全部复用既有接缝，不新增第二套实现）
//!
//! - playback：ServerContext.playback_source（晚绑定持有者，启动 / PATCH 动态
//!   装配成功后都能读到真实读数）；
//! - speech：mod_capabilities::speech_recognizer（与 HTTP ASR 端点同一密钥真源）；
//! - model_catalog：mod_capabilities::model_catalog（唯一模型根）；
//! - config.get / config.patch：mods.json 的 mods.<id>.config（写走宿主单写者
//!   OwnConfigWriter，读回当前 manifest 视图）；
//! - app.open_session：同目录 launcher（session.rs）；
//! - session.say：supervisor 槽位晚绑定（与 HostChannels.say 同一语义）。
//!
//! **不注入**任何密钥 / 上游 URL / 文件系统路径给 Mod：错误体里只有稳定码。

use std::sync::Arc;
use std::time::{Duration, Instant};

use live2d_ai_mod_system::{HostReadiness, OwnConfigOutcome};

use super::caps::{AppOpenFn, Capabilities, ConfigGetFn, ConfigPatchFn, ConfigPatchOutcome, SayFn};
use crate::web_api::ServerContext;

#[path = "../packed_mods/a2a_llm.rs"]
#[allow(dead_code)]
mod text_service;

/// config.patch 等终态的上限（协议 §2.5：≤2s）。
const CONFIG_SETTLE_TIMEOUT: Duration = Duration::from_secs(2);
/// 等终态的轮询步长（写回线程正常在毫秒级落定）。
const CONFIG_SETTLE_POLL: Duration = Duration::from_millis(20);

/// 把宿主接缝装成协议能力（cli_entry 在 registry 装配完成后调用一次）。
pub(crate) fn install_web_capabilities(
    ctx: &ServerContext,
    writer: &Arc<crate::mod_registry::OwnConfigWriter>,
    readiness: &HostReadiness,
) {
    let playback = ctx.playback_source.capability();
    let speech = crate::web_api::mod_capabilities::speech_recognizer(Arc::clone(&ctx.status_ctx));
    let model_catalog = crate::web_api::mod_capabilities::model_catalog();

    // config.get：从当前 mods.json 视图读该 Mod 的 config（缺 = {}）。
    let registry = Arc::clone(&ctx.mod_registry);
    let config_get: Arc<ConfigGetFn> = Arc::new(move |id| {
        let guard = registry.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .manifest_value()
            .get("mods")
            .and_then(|mods| mods.get(id))
            .and_then(|entry| entry.get("config"))
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}))
    });

    // config.patch：宿主单写者 + 账本终态（≤2s）；被拒 / 超时 → config_rejected。
    let writer_for_patch = Arc::clone(writer);
    let config_patch: Arc<ConfigPatchFn> = Arc::new(move |id, patch| {
        let Some(seq) = writer_for_patch.submit_runtime(id, patch) else {
            return ConfigPatchOutcome::Rejected(
                "上一笔写回尚未落定，或写回服务已停止；请稍后重试".to_string(),
            );
        };
        let deadline = Instant::now() + CONFIG_SETTLE_TIMEOUT;
        loop {
            match writer_for_patch.ledger_runtime(id).outcome(seq) {
                OwnConfigOutcome::Succeeded => {
                    let status = writer_for_patch.status_runtime(id);
                    return ConfigPatchOutcome::Accepted {
                        seq,
                        confirmed_version: status.confirmed_version,
                    };
                }
                OwnConfigOutcome::Failed(err) => return ConfigPatchOutcome::Rejected(err),
                OwnConfigOutcome::InFlight | OwnConfigOutcome::Untraceable => {
                    if Instant::now() >= deadline {
                        return ConfigPatchOutcome::Rejected(
                            "等待写回终态超时（2s），宿主未确认落盘".to_string(),
                        );
                    }
                    std::thread::sleep(CONFIG_SETTLE_POLL);
                }
            }
        }
    });

    // app.open_session：端口来自 readiness（bind 成功后才发布）。
    let readiness_for_open = readiness.clone();
    let app_open_session: Arc<AppOpenFn> = Arc::new(move || {
        let port = readiness_for_open.try_ready()?.port;
        super::session::open_native_session(port)
    });

    // session.say：supervisor 槽位晚绑定（无 supervisor = 不受理，但不是缺能力）。
    let say_slot = ctx.supervisor_slot.clone();
    let say: Arc<SayFn> = Arc::new(move |text: String| {
        if text.trim().is_empty() {
            return false;
        }
        say_slot
            .try_get()
            .is_some_and(|supervisor| supervisor.say(text))
    });

    ctx.mod_runtime.set_capabilities(Capabilities {
        playback: Some(playback),
        speech: Some(speech),
        model_catalog: Some(model_catalog),
        config_get: Some(config_get),
        config_patch: Some(config_patch),
        app_open_session: Some(app_open_session),
        say: Some(say),
        session_prompts: Some(ctx.supervisor_slot.mod_session_prompts()),
        text_generate: {
            let status = Arc::clone(&ctx.status_ctx);
            Some(Arc::new(move |system, text, timeout_ms| {
                text_service::generate_messages_with_settings(
                    &status.settings_snapshot(),
                    system,
                    text,
                    timeout_ms,
                    &live2d_ai_runtime::secrets::lookup,
                )
            }))
        },
    });
}
