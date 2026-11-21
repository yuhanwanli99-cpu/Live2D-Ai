//! [`web_host_channels`](super::cli_entry::web_host_channels) 的晚绑定回归
//!（M1R，desk-pet 拆分）。
//!
//! 守的是「无配置启动 → PATCH 动态装配」时序：HostChannels 先于 supervisor
//! 构造，回路必须**现取**才拿得到后来装配的能力。旧实现静态捕获，动态装配后
//! Mod 的 say 仍是假成功 / session_prompts 仍是空表。

use std::sync::Arc;

use super::ServerContext;
use super::cli_entry::web_host_channels;

/// 构造一个真实（但端点不可达）的 supervisor 句柄：say 走 try_send 进
/// 容量 1 通道，不需要网络。测试结束 Arc drop → quit + join 自动回收。
fn unreachable_supervisor() -> Arc<crate::supervisor::SupervisorHandle> {
    let client = live2d_ai_runtime::OpenAiClient::new(
        live2d_ai_runtime::LlmConfig::new("http://127.0.0.1:1/v1", "m"),
        live2d_ai_runtime::TtsConfig::new("http://127.0.0.1:2/v1", "alloy"),
    )
    .expect("client");
    Arc::new(crate::supervisor::spawn_supervisor(
        crate::supervisor::SupervisorConfig {
            client,
            conversation: live2d_ai_runtime::ConversationConfig::new("人设"),
            capabilities: live2d_ai_core::ModelCapabilities::all(),
            audio: None,
            config_path: None,
            mod_events: None,
        },
        |_ev| {},
    ))
}

fn channels() -> (ServerContext, crate::mod_registry::HostChannels) {
    let ctx = ServerContext::new(
        live2d_ai_runtime::AppSettings::default(),
        "/nonexistent/live2d-ai.toml".to_string(),
        None,
    );
    let (readiness, _signal) = live2d_ai_mod_system::readiness_channel();
    let writer = crate::mod_registry::OwnConfigWriter::spawn();
    let channels = web_host_channels(&ctx, "/nonexistent/live2d-ai.toml", &readiness, &writer);
    (ctx, channels)
}

/// 无 supervisor（槽位空）：say 必须 `false`——不是「入队了就算成功」，
/// 而是如实报告「没有主链可受理」。
#[test]
fn say_is_refused_while_no_supervisor_is_assembled() {
    let (_ctx, ch) = channels();
    assert!(!(ch.say)("你好".to_string()), "空槽位必须拒绝，不得假成功");
}

/// 空 / 纯空白文本：即便 supervisor 就位也拒绝（ASR 转写为空、输入框误触
/// 不该变成一条「已受理」的空轮次）。
#[test]
fn say_rejects_blank_text_even_with_a_supervisor() {
    let (ctx, ch) = channels();
    ctx.supervisor_slot.set(unreachable_supervisor());
    assert!(!(ch.say)("".to_string()));
    assert!(!(ch.say)("   \t\r\n ".to_string()));
    // 非空文本正常受理（进入 supervisor 的容量 1 通道）。
    assert!((ch.say)("真实的一句话".to_string()));
}

/// 动态装配后 say 打通：同一个 HostChannels 句柄，装配前后行为不同。
#[test]
fn say_binds_late_to_the_assembled_supervisor() {
    let (ctx, ch) = channels();
    assert!(!(ch.say)("你好".to_string()));
    ctx.supervisor_slot.set(unreachable_supervisor());
    assert!((ch.say)("你好".to_string()), "装配后必须打通");
}

/// session_prompts 同样晚绑定：空槽位 disabled，装配后 enabled 且写读同表。
#[test]
fn session_prompts_bind_late_and_share_the_live_table() {
    let (ctx, ch) = channels();
    assert!(!ch.session_prompts.enabled(), "空槽位如实 disabled");

    ctx.supervisor_slot.set(unreachable_supervisor());
    assert!(ch.session_prompts.enabled(), "装配后必须可用");
    ch.session_prompts
        .set_owned("persona", "session-a", "这张卡属于 A 会话");
    assert_eq!(
        ch.session_prompts.get("session-a").as_deref(),
        Some("这张卡属于 A 会话"),
        "写入与读取必须是同一张活表（supervisor 每轮读的那张）"
    );
}

/// playback：未装配读静音；`playback_source.set` 后同一能力句柄读到新源
///（启动装配与 PATCH 动态装配共用这条时序）。
#[test]
fn playback_reads_through_the_late_bound_source() {
    let (ctx, ch) = channels();
    assert!(!ch.playback.read().playback_active);
    assert_eq!(ch.playback.read().mouth_level, None);

    ctx.playback_source
        .set(live2d_ai_mod_system::ModPlayback::new(|| {
            live2d_ai_mod_system::PlaybackReading {
                playback_active: true,
                mouth_level: Some(0.5),
            }
        }));
    assert!(ch.playback.read().playback_active);
    assert_eq!(ch.playback.read().mouth_level, Some(0.5));
}
