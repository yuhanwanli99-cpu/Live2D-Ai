//! 协议 2 HTTP 端点（S6，2026-11-29）。
//!
//! 全部端点在请求循环里**前于 dispatch** 接手（与 chat / mods 同款前置路由）：
//! 它们是协议内部面，不属于浏览器同源 API 面。鉴权边界是**一次性 Bearer
//! 令牌**（协议 §2），不是 Origin：
//!
//! - 缺令牌 / 未知令牌 → 401 unauthorized（错误体与协议 §2 同形）；
//! - 令牌见过但实例已停 / 已换代 → 403 host_context_missing；
//! - 令牌有效 → 进对应端点。
//!
//! 为什么不套 dispatcher 的 Origin + Content-Type 强校验：本端点的客户端是
//! **本机原生进程**（桌宠），浏览器永远拿不到令牌；令牌本身就是比 Origin 更
//! 强的凭据，再要求 Origin 只会让合法客户端连不上。监听仍只绑 127.0.0.1
//!（宿主既有纪律）。
//!
//! 端点（method 一律 POST，除只读状态在 mods_routes）：
//! - /hello → Welcome；/ready → {"ok":true}；/error → {"ok":true}；
//! - /close → {"ok":true}；/call → 恒 200 + CallResponse。
//!
//! WS 事件流（GET /events）在 [`super::ws`] 处理，不走本模块。

use std::io::Cursor;

use tiny_http::{Header, Method, Response, StatusCode};

use live2d_ai_mod_protocol::{
    CallRequest, CloseReport, ErrorReport, Hello, PROTOCOL_V2, ReadyReport, Welcome, capability,
    error_code, incompatible_message, is_capability_protocol, missing_required,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::caps::dispatch_call;
use super::events::snapshot_info;
use super::registry::Resolve;
use crate::web_api::ServerContext;

/// 协议 2 端点前缀（请求循环用它做前置分派）。
pub(crate) const HTTP_PREFIX: &str = "/api/v1/mod-runtime";
const HELLO_PATH: &str = "/api/v1/mod-runtime/hello";
const READY_PATH: &str = "/api/v1/mod-runtime/ready";
const ERROR_PATH: &str = "/api/v1/mod-runtime/error";
const CLOSE_PATH: &str = "/api/v1/mod-runtime/close";
const CALL_PATH: &str = "/api/v1/mod-runtime/call";

/// 路径是否属于协议 2 的 HTTP 面（WS 路径也算前缀内，由请求循环先分流）。
pub(crate) fn is_http_path(path: &str) -> bool {
    path.starts_with(HTTP_PREFIX)
}

/// 解析 Authorization: Bearer <token>（大小写不敏感的前缀；空令牌 = None）。
pub(crate) fn bearer_token(header: Option<&str>) -> Option<String> {
    let header = header?;
    let (scheme, token) = header.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

/// 处理一个协议 2 HTTP 请求。
pub(crate) fn handle_http(
    ctx: &ServerContext,
    method: &Method,
    path: &str,
    auth: Option<&str>,
    body: &str,
) -> Response<Cursor<Vec<u8>>> {
    let token = bearer_token(auth);
    let id = match ctx.mod_runtime.resolve(token.as_deref()) {
        Resolve::Active { id } => id,
        Resolve::Stale => return host_context_missing(),
        Resolve::Unauthorized => return unauthorized(),
    };
    let Some(token) = token else {
        return unauthorized();
    };
    if *method != Method::Post {
        return method_not_allowed(path);
    }
    match path {
        HELLO_PATH => handle_hello(ctx, &token, &id, body),
        READY_PATH => handle_ready(ctx, &token, body),
        ERROR_PATH => handle_error(ctx, &token, body),
        CLOSE_PATH => handle_close(ctx, &token, body),
        CALL_PATH => handle_call(ctx, &id, body),
        _ => json_response(
            StatusCode(404),
            &json!({"ok": false, "error": {"code": "not_found", "message": format!("未知协议 2 端点 {path:?}")}}),
        ),
    }
}

/// hello：协议版本与 mod id 校验 → 幂等记 ready → 下发 Welcome。
fn handle_hello(
    ctx: &ServerContext,
    token: &str,
    id: &str,
    body: &str,
) -> Response<Cursor<Vec<u8>>> {
    let hello: Hello = match parse_body(body) {
        Ok(hello) => hello,
        Err(resp) => return resp,
    };
    if !is_capability_protocol(&hello.protocol) {
        return json_response(
            StatusCode(409),
            &json!({
                "ok": false,
                "error": {
                    "code": error_code::PROTOCOL_INCOMPATIBLE,
                    "message": incompatible_message(&hello.protocol),
                }
            }),
        );
    }
    if hello.mod_id != id {
        return bad_request(format!(
            "Hello.mod_id={:?} 与令牌绑定的实例 id={id:?} 不符",
            hello.mod_id
        ));
    }
    ctx.mod_runtime.mark_ready(token, hello.window.clone());
    let welcome = build_welcome(ctx, id);
    json_response(StatusCode(200), &welcome)
}

/// 组装 Welcome（协议 §2.1 的一张表；缺省值都是「如实空」而不是伪造）。
pub(crate) fn build_welcome(ctx: &ServerContext, id: &str) -> Welcome {
    let caps = ctx.mod_runtime.capabilities();
    let snapshot = ctx.frontend_events_hub.snapshot();
    let config = caps
        .config_get
        .as_ref()
        .map(|get| get(id))
        .unwrap_or_else(|| json!({}));
    let model = caps
        .model_catalog
        .as_ref()
        .and_then(|catalog| catalog.catalog())
        .map(super::caps::model_catalog_info)
        .unwrap_or_default();
    let playback = caps
        .playback
        .as_ref()
        .map(super::caps::playback_snapshot_reading)
        .unwrap_or_default();
    Welcome {
        protocol: PROTOCOL_V2.to_string(),
        host_version: env!("CARGO_PKG_VERSION").to_string(),
        mod_id: id.to_string(),
        session_id: snapshot.session.clone().unwrap_or_default(),
        capabilities: capability::ALL
            .iter()
            .map(|name| (*name).to_string())
            .collect(),
        event_seq: snapshot.last_seq,
        epoch: snapshot.epoch,
        config,
        model,
        playback,
        frontend: snapshot_info(&snapshot),
    }
}

/// ready：窗口可见 + 功能就绪。未 hello 先 ready → 409 bad_request。
fn handle_ready(ctx: &ServerContext, token: &str, body: &str) -> Response<Cursor<Vec<u8>>> {
    let report: ReadyReport = match parse_body(body) {
        Ok(report) => report,
        Err(resp) => return resp,
    };
    let missing = if report.window.opened {
        missing_required(&report.capabilities)
    } else {
        Vec::new()
    };
    if !missing.is_empty() {
        // 不拒绝：宿主已授予全部能力，Mod 自报缺项是它自己的运行态，记下来
        // 便于排障（协议没有「缺能力就失败」的规定）。
        tracing::warn!(
            target: "mod",
            missing = ?missing,
            "协议 2 Mod 的 ready 上报缺少必需能力（继续记录功能就绪）"
        );
    }
    if !ctx.mod_runtime.mark_function_ready(token, report.window) {
        return bad_request("ready 之前必须先完成 hello 握手".to_string());
    }
    tracing::info!(target: "mod", "协议 2 Mod 功能就绪");
    ok_true()
}

/// error：只记录、不杀进程（错误由桌宠决定是否退出）。
fn handle_error(ctx: &ServerContext, token: &str, body: &str) -> Response<Cursor<Vec<u8>>> {
    let report: ErrorReport = match parse_body(body) {
        Ok(report) => report,
        Err(resp) => return resp,
    };
    ctx.mod_runtime
        .record_error(token, &report.code, &report.message, report.retryable);
    tracing::warn!(
        target: "mod",
        code = %report.code,
        retryable = report.retryable,
        message = %report.message,
        "协议 2 Mod 上报错误"
    );
    ok_true()
}

/// close：正常关窗（不是失败），不 kill，等进程自行退出。
fn handle_close(ctx: &ServerContext, token: &str, body: &str) -> Response<Cursor<Vec<u8>>> {
    let report: CloseReport = match parse_body(body) {
        Ok(report) => report,
        Err(resp) => return resp,
    };
    ctx.mod_runtime.mark_closed(token, &report.reason);
    ok_true()
}

/// call：恒 200 + CallResponse（方法级失败在 ok:false）。
fn handle_call(ctx: &ServerContext, id: &str, body: &str) -> Response<Cursor<Vec<u8>>> {
    let request: CallRequest = match parse_body(body) {
        Ok(request) => request,
        Err(resp) => return resp,
    };
    let caps = ctx.mod_runtime.capabilities();
    let response = dispatch_call(&caps, &ctx.frontend_events_hub, id, &request);
    json_response(StatusCode(200), &response)
}

/// 只读状态端点（GET /api/v1/mods/runtime，由 mods_routes 前置于它自己的子路由）。
pub(crate) fn handle_status(ctx: &ServerContext) -> Response<Cursor<Vec<u8>>> {
    // 先做一次进程存活探测：崩溃/被杀的实例不能继续报 ready（M4 复验要求崩溃可见）。
    ctx.mod_runtime
        .mark_exited_if_dead(crate::mod_external::proc_alive);
    json_response(StatusCode(200), &ctx.mod_runtime.status_json())
}

// ---------------------------------------------------------------- 响应 helper

fn parse_body<T: DeserializeOwned>(body: &str) -> Result<T, Response<Cursor<Vec<u8>>>> {
    serde_json::from_str::<T>(body)
        .map_err(|err| bad_request(format!("请求体不是合法的协议 JSON：{err}")))
}

fn json_response<T: serde::Serialize>(status: StatusCode, value: &T) -> Response<Cursor<Vec<u8>>> {
    let body = serde_json::to_vec(value).unwrap_or_else(|err| {
        format!("{{\"ok\":false,\"error\":{{\"code\":\"internal_error\",\"message\":{err:?}}}}}")
            .into_bytes()
    });
    Response::from_data(body)
        .with_status_code(status)
        .with_header(
            Header::from_bytes(
                &b"Content-Type"[..],
                &b"application/json; charset=utf-8"[..],
            )
            .expect("Content-Type header"),
        )
        .with_header(
            Header::from_bytes(&b"Cache-Control"[..], &b"no-cache"[..])
                .expect("Cache-Control header"),
        )
}

fn ok_true() -> Response<Cursor<Vec<u8>>> {
    json_response(StatusCode(200), &json!({"ok": true}))
}

/// 401：缺 / 错令牌。
fn unauthorized() -> Response<Cursor<Vec<u8>>> {
    json_response(
        StatusCode(401),
        &json!({
            "ok": false,
            "error": {
                "code": error_code::UNAUTHORIZED,
                "message": "缺少或无效的 Bearer 令牌（LIVE2D_MOD_TOKEN）",
            }
        }),
    )
}

/// 403：令牌存在但实例已停 / 已换代。
fn host_context_missing() -> Response<Cursor<Vec<u8>>> {
    json_response(
        StatusCode(403),
        &json!({
            "ok": false,
            "error": {
                "code": error_code::HOST_CONTEXT_MISSING,
                "message": "该令牌对应的实例已停止或已被新实例取代；请等待宿主重新拉起或读取新上下文",
            }
        }),
    )
}

/// 400：请求形状不合法（协议 §2.1 的 bad_request）。
fn bad_request(message: String) -> Response<Cursor<Vec<u8>>> {
    json_response(
        StatusCode(400),
        &json!({
            "ok": false,
            "error": { "code": error_code::BAD_REQUEST, "message": message }
        }),
    )
}

fn method_not_allowed(path: &str) -> Response<Cursor<Vec<u8>>> {
    json_response(
        StatusCode(405),
        &json!({
            "ok": false,
            "error": {
                "code": "method_not_allowed",
                "message": format!("协议 2 端点 {path:?} 仅支持 POST"),
            }
        }),
    )
}

/// 明文协议错误体（测试 / 其它模块复用；不含任何宿主内部细节）。
pub(crate) fn error_body(code: &str, message: &str) -> Value {
    json!({"ok": false, "error": {"code": code, "message": message}})
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
