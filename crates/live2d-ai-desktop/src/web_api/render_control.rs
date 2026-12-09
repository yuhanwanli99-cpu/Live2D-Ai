//! 本机舞台设置与动作试播。帧流继续只负责发送画面。
use std::io::Cursor;
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Duration;

use l2d_preset::preset::PresetScales;
use serde::Deserialize;
use serde_json::json;
use tiny_http::{Response, StatusCode};

use super::app_routes::json_response;

#[derive(Clone, Copy)]
pub(super) struct RenderSettings {
    pub lip_sync: bool,
    pub mouth_sensitivity: f32,
    pub idle_enabled: bool,
    pub paused: bool,
    pub scales: PresetScales,
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            lip_sync: true,
            mouth_sensitivity: 1.0,
            idle_enabled: true,
            paused: false,
            scales: PresetScales::PRODUCT_DEFAULT,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SettingsPatch {
    lip_sync: Option<bool>,
    mouth_sensitivity: Option<f32>,
    idle_enabled: Option<bool>,
    paused: Option<bool>,
    action_scales: Option<ScalePatch>,
    #[serde(rename = "viewport_width")]
    viewport_width: Option<u32>,
    #[serde(rename = "viewport_height")]
    viewport_height: Option<u32>,
    #[serde(rename = "viewport_scale")]
    viewport_scale: Option<f32>,
    #[serde(rename = "offset_x")]
    offset_x: Option<f32>,
    #[serde(rename = "offset_y")]
    offset_y: Option<f32>,
    #[serde(rename = "target_fps")]
    target_fps: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScalePatch {
    head: f32,
    body: f32,
    expression: f32,
}

#[derive(Deserialize)]
pub(super) struct Preview {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub cues: Vec<serde_json::Value>,
    pub intensity: Option<f64>,
    pub ttl_ms: Option<f64>,
}

pub(super) struct PreviewRequest {
    pub preview: Preview,
    pub generation: u64,
    pub answer: mpsc::SyncSender<bool>,
}

fn settings() -> &'static Mutex<RenderSettings> {
    static SETTINGS: OnceLock<Mutex<RenderSettings>> = OnceLock::new();
    SETTINGS.get_or_init(|| Mutex::new(RenderSettings::default()))
}

static PREVIEW: Mutex<Option<PreviewRequest>> = Mutex::new(None);

pub(super) fn current() -> RenderSettings {
    *settings().lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn take_preview() -> Option<PreviewRequest> {
    PREVIEW.lock().unwrap_or_else(|e| e.into_inner()).take()
}

fn reply(status: u16, message: &str) -> Response<Cursor<Vec<u8>>> {
    json_response(StatusCode(status), &json!({"message": message}))
}

pub(super) fn patch(body: &str) -> Response<Cursor<Vec<u8>>> {
    let Ok(patch) = serde_json::from_str::<SettingsPatch>(body) else {
        return reply(400, "舞台设置格式不正确");
    };
    let size = match (patch.viewport_width, patch.viewport_height) {
        (Some(width), Some(height)) if super::render_stream::valid_viewport(width, height) => {
            Some((width, height))
        }
        (None, None) => None,
        _ => return reply(400, "舞台像素尺寸不正确"),
    };
    let scale = patch.viewport_scale;
    if scale.is_some_and(|scale| !(0.5..=3.0).contains(&scale)) {
        return reply(400, "舞台缩放倍率须在 0.5 到 3.0 之间");
    }
    let (x, y) = (patch.offset_x, patch.offset_y);
    if [x, y].into_iter().flatten().any(|offset| !(-2.0..=2.0).contains(&offset)) {
        return reply(400, "舞台偏移超出范围");
    }
    if let Some(fps) = patch.target_fps {
        if !(15..=240).contains(&fps) {
            return reply(400, "帧率上限须在 15 到 240 之间");
        }
        super::render_stream::set_target_fps(fps);
    }
    let viewport_generation = (size.is_some() || scale.is_some() || x.is_some() || y.is_some())
        .then(|| super::render_stream::set_viewport(size, scale, x, y));
    let mut state = settings().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(value) = patch.lip_sync {
        state.lip_sync = value;
    }
    if let Some(value) = patch.mouth_sensitivity {
        state.mouth_sensitivity = value.clamp(0.0, 4.0);
    }
    if let Some(value) = patch.idle_enabled {
        state.idle_enabled = value;
    }
    if let Some(value) = patch.paused {
        state.paused = value;
    }
    if let Some(scale) = patch.action_scales {
        state.scales = PresetScales {
            head: scale.head,
            body: scale.body,
            expression: scale.expression,
        }
        .clamped();
    }
    let mut response = json!({
        "lip_sync": state.lip_sync,
        "mouth_sensitivity": state.mouth_sensitivity,
        "idle_enabled": state.idle_enabled,
        "paused": state.paused,
        "action_scales": {
            "head": state.scales.head,
            "body": state.scales.body,
            "expression": state.scales.expression,
        },
    });
    if let Some(generation) = viewport_generation {
        response["viewport_generation"] = json!(generation);
    }
    json_response(StatusCode(200), &response)
}

pub(super) fn preview(body: &str) -> Response<Cursor<Vec<u8>>> {
    let Ok(preview) = serde_json::from_str::<Preview>(body) else {
        return reply(400, "动作试播请求格式不正确");
    };
    if (preview.id.is_empty() == preview.cues.is_empty()) || preview.id.len() > 128 || preview.cues.len() > 3 {
        return reply(400, "动作名称不正确");
    }
    let (send, receive) = mpsc::sync_channel(1);
    let generation = super::render_stream::current_generation();
    {
        let mut pending = PREVIEW.lock().unwrap_or_else(|e| e.into_inner());
        *pending = Some(PreviewRequest {
            preview,
            generation,
            answer: send,
        });
    }
    match receive.recv_timeout(Duration::from_millis(700)) {
        Ok(true) => reply(200, "舞台已应用"),
        Ok(false) => reply(422, "当前舞台不支持这个动作"),
        Err(_) => {
            PREVIEW.lock().unwrap_or_else(|e| e.into_inner()).take();
            reply(503, "舞台还没有加载好，请加载模型后再试")
        }
    }
}
