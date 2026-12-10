//! 正式回环入口转给已启用的进程包。协议与业务由独立仓处理。

use std::io::Cursor;

use serde_json::{Value, json};
use tiny_http::{Method, Response, StatusCode};

use crate::web_api::{ServerContext, security};

pub(super) const EXTERNAL: &str = "/api/v1/external/chat";

pub(super) fn is_running(path: &str) -> bool {
    let id = if path == EXTERNAL {
        "external-input"
    } else if super::a2a_gate::is_a2a_path(path) {
        "a2a"
    } else {
        return false;
    };
    crate::mod_external::proc_alive(id) == Some(true)
}

pub(super) fn handle(
    ctx: &ServerContext,
    request: &tiny_http::Request,
    path: &str,
    body: &str,
    origin: Option<&str>,
    content_type: Option<&str>,
) -> Response<Cursor<Vec<u8>>> {
    if *request.method() == Method::Post {
        if !security::is_json_content_type(content_type) {
            return error(
                415,
                "unsupported_media_type",
                "Content-Type 必须为 application/json",
            );
        }
        if !security::is_allowed_origin(origin, &ctx.security) {
            let err = match origin {
                Some(value) => security::MutatingCheckError::BadOrigin {
                    got: Some(value.to_owned()),
                },
                None => security::MutatingCheckError::NoOrigin,
            };
            return security::mutating_check_error_response(&err);
        }
    }
    if path == EXTERNAL {
        return external(ctx, request, body);
    }
    let args = json!({"method":request.method().as_str(),"path":path,"body":body,"port":ctx.security.port});
    let result = crate::mod_external::call_process(
        "a2a",
        "command",
        json!({"command":"protocol_request","args":args}),
    );
    match result {
        Some(Ok(reply)) => {
            let status = reply["status"]
                .as_u64()
                .and_then(|code| u16::try_from(code).ok())
                .unwrap_or(502);
            let response = super::app_routes::json_response(StatusCode(status), &reply["body"]);
            if reply["allow_get"] == true {
                return response.with_header(
                    tiny_http::Header::from_bytes("Allow", "GET").expect("Allow header"),
                );
            }
            response
        }
        Some(Err(err)) => error(503, &err.code, &err.message),
        None => error(404, "mod_disabled", "A2A 功能包未启用"),
    }
}

fn external(
    ctx: &ServerContext,
    request: &tiny_http::Request,
    body: &str,
) -> Response<Cursor<Vec<u8>>> {
    if *request.method() != Method::Post {
        return error(405, "method_not_allowed", "外部文本入口仅支持 POST");
    }
    let Ok(payload) = serde_json::from_str::<Value>(body) else {
        return error(400, "invalid_payload", "请求体必须为 JSON 对象");
    };
    let Some(text) = payload["text"]
        .as_str()
        .filter(|text| !text.trim().is_empty())
    else {
        return error(400, "invalid_payload", "text 必填且非空");
    };
    let configured = live2d_ai_runtime::secrets::lookup("EXTERNAL_INPUT_TOKEN").or_else(|| {
        let registry = ctx.mod_registry.lock().unwrap_or_else(|e| e.into_inner());
        registry.manifest_value()["mods"]["external-input"]["config"]["token"]
            .as_str()
            .map(str::to_owned)
    });
    let bearer = request
        .headers()
        .iter()
        .find(|header| header.field.equiv("Authorization"))
        .and_then(|header| super::mod_runtime::bearer_token(Some(header.value.as_str())));
    if let Some(token) = configured
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
        && payload["token"].as_str() != Some(token)
        && bearer.as_deref() != Some(token)
    {
        return error(401, "unauthorized", "token 缺失或不匹配");
    }
    match crate::mod_external::call_process(
        "external-input",
        "command",
        json!({"command":"test_inject","args":{"text":text}}),
    ) {
        Some(Ok(reply)) if reply["accepted"] == true => {
            super::app_routes::json_response(StatusCode(200), &json!({"ok":true,"accepted":true}))
        }
        Some(Ok(_)) => error(409, "busy", "主链忙，未接收本次文本"),
        Some(Err(err)) => error(400, &err.code, &err.message),
        None => error(404, "mod_disabled", "外部文本功能包未启用"),
    }
}

fn error(status: u16, code: &str, message: &str) -> Response<Cursor<Vec<u8>>> {
    super::app_routes::json_response(
        StatusCode(status),
        &json!({"error":{"code":code,"message":message}}),
    )
}
