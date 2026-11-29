//! 协议 2 HTTP 端点单测：鉴权 401 / 换代 403 / hello 409 与 Welcome 字段 /
//! ready / error / close / call 的 200 语义。
//!
//! 不启 HTTP server、不 spawn 子进程：直接构造 ServerContext + 注册表实例，
//! 调 handle_http 并解析响应体（与 mods_routes 测试同一纪律）。

use std::io::{Cursor, Read};
use std::path::PathBuf;
use std::sync::Arc;

use live2d_ai_mod_protocol::{PROTOCOL_V2, capability, error_code, method, missing_required};
use live2d_ai_mod_system::{
    FrontendEventKind, ModModelCatalog, ModPlayback, ModelCatalog, ModelCatalogEntry,
    PlaybackReading,
};
use serde_json::{Value, json};
use tiny_http::{Method, Response, StatusCode};

use super::*;
use crate::web_api::ServerContext;
use crate::web_api::mod_runtime::Capabilities;

fn ctx() -> ServerContext {
    ServerContext::new(
        live2d_ai_runtime::AppSettings::default(),
        "/tmp/mod-runtime-test.toml".to_string(),
        None,
    )
}

fn body_of(response: Response<Cursor<Vec<u8>>>) -> Value {
    let mut reader = response.into_reader();
    let mut text = String::new();
    reader.read_to_string(&mut text).expect("读响应体");
    serde_json::from_str(&text).unwrap_or_else(|err| panic!("响应不是 JSON：{err}；正文={text}"))
}

fn auth(token: &str) -> String {
    format!("Bearer {token}")
}

fn post(ctx: &ServerContext, path: &str, auth_header: Option<&str>, body: &str) -> Value {
    body_of(handle_http(ctx, &Method::Post, path, auth_header, body))
}

fn hello_body(mod_id: &str, protocol: &str) -> String {
    json!({
        "protocol": protocol,
        "mod_id": mod_id,
        "mod_version": "0.1.0",
        "capabilities": capability::ALL,
        "last_event_seq": 0,
        "last_epoch": 0,
    })
    .to_string()
}

fn spawn_instance(ctx: &ServerContext, id: &str) -> String {
    ctx.mod_runtime.begin_spawn(id, PROTOCOL_V2).token
}

fn install_fake_caps(ctx: &ServerContext) {
    ctx.mod_runtime.set_capabilities(Capabilities {
        playback: Some(ModPlayback::new(|| PlaybackReading {
            playback_active: true,
            mouth_level: Some(0.25),
        })),
        config_get: Some(Arc::new(
            |id: &str| json!({"skin": format!("{id}-default")}),
        )),
        model_catalog: Some(ModModelCatalog::new(|| {
            Some(ModelCatalog {
                root: PathBuf::from("/tmp/models"),
                builtin_rel_path: "bai/runtime/bai.model3.json".to_string(),
                entries: vec![ModelCatalogEntry {
                    name: "白".to_string(),
                    rel_path: "bai/runtime/bai.model3.json".to_string(),
                }],
            })
        })),
        ..Capabilities::default()
    });
}

#[test]
fn missing_or_unknown_token_is_401_unauthorized() {
    let ctx = ctx();
    let no_token = post(&ctx, HELLO_PATH, None, &hello_body("desk-pet", PROTOCOL_V2));
    assert_eq!(no_token["error"]["code"], error_code::UNAUTHORIZED);

    let bogus = post(
        &ctx,
        HELLO_PATH,
        Some(&auth("0123456789abcdef0123456789abcdef")),
        &hello_body("desk-pet", PROTOCOL_V2),
    );
    assert_eq!(bogus["error"]["code"], error_code::UNAUTHORIZED);
    assert_eq!(bogus["ok"], false);
}

#[test]
fn token_of_retired_instance_is_403_host_context_missing() {
    let ctx = ctx();
    let token = spawn_instance(&ctx, "desk-pet");
    ctx.mod_runtime.abort(&token);
    let response = post(
        &ctx,
        HELLO_PATH,
        Some(&auth(&token)),
        &hello_body("desk-pet", PROTOCOL_V2),
    );
    assert_eq!(response["error"]["code"], error_code::HOST_CONTEXT_MISSING);
}

#[test]
fn hello_with_protocol_1_is_409_protocol_incompatible() {
    let ctx = ctx();
    let token = spawn_instance(&ctx, "desk-pet");
    let response = post(
        &ctx,
        HELLO_PATH,
        Some(&auth(&token)),
        &hello_body("desk-pet", "1"),
    );
    assert_eq!(response["ok"], false);
    assert_eq!(response["error"]["code"], error_code::PROTOCOL_INCOMPATIBLE);
    let message = response["error"]["message"].as_str().unwrap();
    assert!(message.contains("协议不兼容"), "{message}");
}

#[test]
fn hello_with_mismatched_mod_id_is_409_bad_request() {
    let ctx = ctx();
    let token = spawn_instance(&ctx, "desk-pet");
    let response = post(
        &ctx,
        HELLO_PATH,
        Some(&auth(&token)),
        &hello_body("other-pet", PROTOCOL_V2),
    );
    assert_eq!(response["error"]["code"], error_code::BAD_REQUEST);
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("desk-pet")
    );
}

#[test]
fn hello_returns_full_welcome_snapshot() {
    let ctx = ctx();
    install_fake_caps(&ctx);
    ctx.frontend_events_hub.publish(
        FrontendEventKind::UserLine {
            text: "你好".to_string(),
        },
        2,
        Some("session-1".to_string()),
        Some(7),
    );
    let token = spawn_instance(&ctx, "desk-pet");
    let welcome = post(
        &ctx,
        HELLO_PATH,
        Some(&auth(&token)),
        &hello_body("desk-pet", PROTOCOL_V2),
    );
    assert_eq!(welcome["protocol"], PROTOCOL_V2);
    assert!(!welcome["host_version"].as_str().unwrap().is_empty());
    assert_eq!(welcome["mod_id"], "desk-pet");
    assert_eq!(welcome["session_id"], "session-1");
    assert_eq!(welcome["event_seq"], 1);
    assert_eq!(welcome["epoch"], 2);
    assert_eq!(welcome["config"]["skin"], "desk-pet-default");
    assert_eq!(welcome["model"]["root"], "/tmp/models");
    assert_eq!(welcome["model"]["entries"][0]["name"], "白");
    assert_eq!(welcome["playback"]["active"], true);
    assert_eq!(welcome["playback"]["mouth"], 0.25);
    assert_eq!(welcome["frontend"]["last_seq"], 1);
    assert_eq!(welcome["frontend"]["session"], "session-1");
    let granted: Vec<String> = welcome["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        granted,
        capability::ALL
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
    );
    assert!(missing_required(&granted).is_empty());
}

#[test]
fn hello_is_idempotent_and_does_not_reset_function_ready() {
    let ctx = ctx();
    let token = spawn_instance(&ctx, "desk-pet");
    let first = post(
        &ctx,
        HELLO_PATH,
        Some(&auth(&token)),
        &hello_body("desk-pet", PROTOCOL_V2),
    );
    assert_eq!(first["mod_id"], "desk-pet");
    let ready = post(
        &ctx,
        READY_PATH,
        Some(&auth(&token)),
        &json!({"window": {"opened": true, "width": 300, "height": 400}, "capabilities": capability::ALL}).to_string(),
    );
    assert_eq!(ready["ok"], true);
    let again = post(
        &ctx,
        HELLO_PATH,
        Some(&auth(&token)),
        &hello_body("desk-pet", PROTOCOL_V2),
    );
    assert_eq!(again["mod_id"], "desk-pet");
    let row = &ctx.mod_runtime.status_json()["mods"][0];
    assert_eq!(row["function_ready"], true, "重复 hello 不得重置功能就绪");
}

#[test]
fn ready_before_hello_is_409_bad_request() {
    let ctx = ctx();
    let token = spawn_instance(&ctx, "desk-pet");
    let response = post(
        &ctx,
        READY_PATH,
        Some(&auth(&token)),
        &json!({"window": {"opened": true}, "capabilities": []}).to_string(),
    );
    assert_eq!(response["error"]["code"], error_code::BAD_REQUEST);
    let row = &ctx.mod_runtime.status_json()["mods"][0];
    assert_eq!(row["function_ready"], false);
}

#[test]
fn ready_after_hello_records_window_and_function_ready() {
    let ctx = ctx();
    let token = spawn_instance(&ctx, "desk-pet");
    post(
        &ctx,
        HELLO_PATH,
        Some(&auth(&token)),
        &hello_body("desk-pet", PROTOCOL_V2),
    );
    let response = post(
        &ctx,
        READY_PATH,
        Some(&auth(&token)),
        &json!({"window": {"opened": true, "title": "桌宠", "width": 320, "height": 480}, "capabilities": capability::ALL}).to_string(),
    );
    assert_eq!(response["ok"], true);
    let row = &ctx.mod_runtime.status_json()["mods"][0];
    assert_eq!(row["handshake"], "ready");
    assert_eq!(row["function_ready"], true);
    assert_eq!(row["window"]["title"], "桌宠");
    assert_eq!(row["window"]["width"], 320);
}

#[test]
fn error_report_is_visible_and_does_not_kill_instance() {
    let ctx = ctx();
    let token = spawn_instance(&ctx, "desk-pet");
    post(
        &ctx,
        HELLO_PATH,
        Some(&auth(&token)),
        &hello_body("desk-pet", PROTOCOL_V2),
    );
    let response = post(
        &ctx,
        ERROR_PATH,
        Some(&auth(&token)),
        &json!({"code": error_code::WINDOW_FAILED, "message": "创建窗口失败", "retryable": false})
            .to_string(),
    );
    assert_eq!(response["ok"], true);
    let row = &ctx.mod_runtime.status_json()["mods"][0];
    assert_eq!(
        row["handshake"], "ready",
        "error 上报不改变握手阶段（不杀进程）"
    );
    assert!(
        row["last_error"]
            .as_str()
            .unwrap()
            .contains("window_failed")
    );
}

#[test]
fn close_report_marks_closed_without_killing() {
    let ctx = ctx();
    let token = spawn_instance(&ctx, "desk-pet");
    post(
        &ctx,
        HELLO_PATH,
        Some(&auth(&token)),
        &hello_body("desk-pet", PROTOCOL_V2),
    );
    let response = post(
        &ctx,
        CLOSE_PATH,
        Some(&auth(&token)),
        &json!({"reason": "window_closed"}).to_string(),
    );
    assert_eq!(response["ok"], true);
    let row = &ctx.mod_runtime.status_json()["mods"][0];
    assert_eq!(row["closed"], true);
}

#[test]
fn call_returns_200_with_call_response_and_capability_errors() {
    let ctx = ctx();
    let token = spawn_instance(&ctx, "desk-pet");
    post(
        &ctx,
        HELLO_PATH,
        Some(&auth(&token)),
        &hello_body("desk-pet", PROTOCOL_V2),
    );
    // event.snapshot 不依赖注入能力：恒可用（宿主 hub 就是权威）。
    let snapshot = post(
        &ctx,
        CALL_PATH,
        Some(&auth(&token)),
        &json!({"id": 7, "method": method::EVENT_SNAPSHOT, "params": {}}).to_string(),
    );
    assert_eq!(snapshot["id"], 7);
    assert_eq!(snapshot["ok"], true);
    assert_eq!(snapshot["result"]["last_seq"], 0);
    // 未注入 playback → 方法级 capability_unavailable，但 HTTP 仍是 200。
    let unavailable = post(
        &ctx,
        CALL_PATH,
        Some(&auth(&token)),
        &json!({"id": 8, "method": method::PLAYBACK_SNAPSHOT, "params": {}}).to_string(),
    );
    assert_eq!(unavailable["id"], 8);
    assert_eq!(unavailable["ok"], false);
    assert_eq!(
        unavailable["error"]["code"],
        error_code::CAPABILITY_UNAVAILABLE
    );
    // 未知方法 → unsupported_method。
    let unknown = post(
        &ctx,
        CALL_PATH,
        Some(&auth(&token)),
        &json!({"id": 9, "method": "pet.dance", "params": {}}).to_string(),
    );
    assert_eq!(unknown["error"]["code"], error_code::UNSUPPORTED_METHOD);
}

#[test]
fn malformed_json_body_is_400_bad_request() {
    let ctx = ctx();
    let token = spawn_instance(&ctx, "desk-pet");
    let response = post(&ctx, HELLO_PATH, Some(&auth(&token)), "{not json");
    assert_eq!(response["error"]["code"], error_code::BAD_REQUEST);
}

#[test]
fn get_on_post_endpoint_is_405() {
    let ctx = ctx();
    let token = spawn_instance(&ctx, "desk-pet");
    let response = handle_http(&ctx, &Method::Get, HELLO_PATH, Some(&auth(&token)), "");
    assert_eq!(response.status_code(), StatusCode(405));
}

#[test]
fn unknown_endpoint_under_prefix_is_404() {
    let ctx = ctx();
    let token = spawn_instance(&ctx, "desk-pet");
    let response = handle_http(
        &ctx,
        &Method::Post,
        "/api/v1/mod-runtime/nope",
        Some(&auth(&token)),
        "{}",
    );
    assert_eq!(response.status_code(), StatusCode(404));
}

#[test]
fn status_handler_lists_protocol2_instances_only() {
    let ctx = ctx();
    let _token = spawn_instance(&ctx, "desk-pet");
    let listed = body_of(handle_status(&ctx));
    let mods = listed["mods"].as_array().unwrap();
    assert_eq!(mods.len(), 1);
    for key in [
        "id",
        "pid",
        "protocol",
        "instance",
        "handshake",
        "function_ready",
        "window",
        "last_error",
        "closed",
        "log_tail",
    ] {
        assert!(mods[0].get(key).is_some(), "状态行缺字段 {key}");
    }
    assert_eq!(mods[0]["id"], "desk-pet");
    assert_eq!(mods[0]["instance"], 1);
}
