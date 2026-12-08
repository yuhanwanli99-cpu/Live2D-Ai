//! Read and change the current process's native audio output level.

use std::io::Cursor;

use tiny_http::{Method, Response, StatusCode};

use super::ServerContext;
use super::app_routes::json_response;
use super::dto::{ErrorDetail, ErrorResponse};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct OutputPatch {
    volume_percent: Option<u8>,
    muted: Option<bool>,
}

pub(super) fn handle(
    ctx: &ServerContext,
    method: &Method,
    body: &str,
) -> Response<Cursor<Vec<u8>>> {
    if *method == Method::Patch {
        let patch = serde_json::from_str::<OutputPatch>(body)
            .ok()
            .filter(|patch| {
                patch.volume_percent.is_none_or(|percent| percent <= 100)
                    && (patch.volume_percent.is_some() || patch.muted.is_some())
            });
        let Some(patch) = patch else {
            return error(
                400,
                "invalid_output_level",
                "音量必须在 0 到 100 之间，静音必须为布尔值",
            );
        };
        if !ctx.native_volume.level().available {
            return error(503, "native_output_unavailable", "原生音频输出当前不可用");
        }
        ctx.native_volume.update(patch.volume_percent, patch.muted);
    }
    json_response(StatusCode(200), &ctx.native_volume.level())
}

fn error(status: u16, code: &'static str, message: &str) -> Response<Cursor<Vec<u8>>> {
    json_response(
        StatusCode(status),
        &ErrorResponse::new(ErrorDetail::new(code, message)),
    )
}

#[cfg(test)]
#[test]
fn native_volume_dispatch_validates_and_writes_device_controls() {
    use live2d_ai_runtime::AppSettings;

    use crate::web_api::dispatch::dispatch_with_security;
    use crate::web_api::security::SecurityContext;

    let ctx = ServerContext::new(AppSettings::default(), "settings.toml".into(), None)
        .with_security(SecurityContext::new(18080, false));
    let patch = |body: &str, origin: Option<&str>| {
        dispatch_with_security(
            &ctx,
            &Method::Patch,
            "/api/v1/audio/output",
            body,
            origin,
            Some("application/json"),
        )
        .status_code()
    };
    let same_origin = Some("http://127.0.0.1:18080");
    let valid = r#"{"volume_percent":25,"muted":true}"#;
    assert_eq!(patch(valid, same_origin), StatusCode(503));
    ctx.native_volume.set_device(true, false);
    assert_eq!(patch(valid, None), StatusCode(403));
    assert_eq!(
        patch(r#"{"volume_percent":101}"#, same_origin),
        StatusCode(400)
    );
    assert_eq!(ctx.native_volume.gain(), 1.0);
    assert_eq!(patch(valid, same_origin), StatusCode(200));
    assert_eq!(ctx.native_volume.gain(), 0.0);
    assert_eq!(patch(r#"{"muted":false}"#, same_origin), StatusCode(200));
    assert_eq!(ctx.native_volume.gain(), 0.25);
}
