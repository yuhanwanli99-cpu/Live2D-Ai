//! 主窗口与桌宠共享的临时输入草稿。
use std::io::Cursor;
use std::sync::Mutex;

use live2d_ai_mod_protocol::ProtocolError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tiny_http::{Method, Response, StatusCode};

use super::responses::json_error as json_response;
use super::security::{self, SecurityContext};

fn error_body(message: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"error":"invalid_draft","message":message}))
        .unwrap_or_default()
}

const PATH: &str = "/api/v1/chat/shared-draft";
static DRAFT: Mutex<Draft> = Mutex::new(Draft {
    revision: 0,
    text: String::new(),
});

#[derive(Clone, Debug, Serialize)]
struct Draft {
    revision: u64,
    text: String,
}

#[derive(Deserialize)]
struct Change {
    revision: u64,
    text: String,
}

fn transact(slot: &mut Draft, change: Option<Change>) -> Result<Value, ProtocolError> {
    if let Some(change) = change {
        if change.text.len() > 32 * 1024 {
            return Err(ProtocolError::new("invalid_params", "草稿超过 32 KiB"));
        }
        if change.revision == slot.revision && change.text != slot.text {
            slot.revision += 1;
            slot.text = change.text;
        }
    }
    Ok(serde_json::json!({ "revision":slot.revision, "text":slot.text }))
}

pub(super) fn call(value: &Value) -> Result<Value, ProtocolError> {
    let patch = if value.as_object().is_some_and(|p| p.is_empty()) {
        None
    } else {
        Some(
            serde_json::from_value(value.clone())
                .map_err(|_| ProtocolError::new("invalid_params", "需要 revision 与 text"))?,
        )
    };
    transact(&mut DRAFT.lock().unwrap_or_else(|e| e.into_inner()), patch)
}

pub(super) fn handle(
    method: &Method,
    path: &str,
    body: &str,
    origin: Option<&str>,
    content_type: Option<&str>,
    security: &SecurityContext,
) -> Option<Response<Cursor<Vec<u8>>>> {
    if path != PATH {
        return None;
    }
    if method != &Method::Post || !security::is_allowed_origin(origin, security) {
        return Some(json_response(
            StatusCode(403),
            error_body("仅允许本地会话请求草稿"),
        ));
    }
    if !security::is_json_content_type(content_type) {
        return Some(json_response(StatusCode(415), error_body("请求需要 JSON")));
    }
    Some(
        match serde_json::from_str(body)
            .ok()
            .and_then(|json| call(&json).ok())
        {
            Some(draft) => json_response(
                StatusCode(200),
                serde_json::to_vec(&draft).unwrap_or_default(),
            ),
            None => json_response(StatusCode(400), error_body("草稿请求无效")),
        },
    )
}

#[cfg(test)]
#[test]
fn stale_revision_does_not_replace_another_window() {
    let mut draft = Draft {
        revision: 0,
        text: String::new(),
    };
    let first = transact(
        &mut draft,
        Some(Change {
            revision: 0,
            text: "甲".into(),
        }),
    )
    .unwrap();
    let stale = transact(
        &mut draft,
        Some(Change {
            revision: 0,
            text: "乙".into(),
        }),
    )
    .unwrap();
    assert_eq!(first, stale);
    assert_eq!(stale["revision"], 1);
    assert_eq!(stale["text"], "甲");
}
