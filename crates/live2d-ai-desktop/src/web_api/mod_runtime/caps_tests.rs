//! 能力调用映射单测（八个方法 + 未注入时的 capability_unavailable）。
//!
//! 全部用假能力句柄（不连上游、不开声卡、不写盘），只验协议映射与失败码。

use std::path::PathBuf;
use std::sync::Arc;

use live2d_ai_mod_protocol::{CallRequest, base64_encode, error_code, method};
use live2d_ai_mod_system::{
    FrontendEventHub, FrontendEventKind, ModModelCatalog, ModPlayback, ModSpeechRecognizer,
    ModelCatalog, ModelCatalogEntry, PlaybackReading, SpeechAudio, SpeechError, SpeechRequest,
};
use serde_json::{Value, json};

use super::*;

fn call(id: u64, method: &str, params: Value) -> CallRequest {
    CallRequest {
        id,
        method: method.to_string(),
        params,
    }
}

fn hub() -> FrontendEventHub {
    FrontendEventHub::new()
}

fn assert_error(response: &CallResponse, code: &str) {
    assert!(!response.ok, "{response:?}");
    let error = response.error.as_ref().expect("失败必须带 error");
    assert_eq!(error.code, code, "{}", error.message);
}

#[test]
fn unknown_method_is_unsupported() {
    let caps = Capabilities::default();
    let response = dispatch_call(&caps, &hub(), "desk-pet", &call(1, "pet.dance", json!({})));
    assert_error(&response, error_code::UNSUPPORTED_METHOD);
    assert_eq!(response.id, 1);
}

#[test]
fn capabilities_are_honestly_unavailable_when_not_injected() {
    let caps = Capabilities::default();
    let hub = hub();
    for (request, label) in [
        (call(1, method::PLAYBACK_SNAPSHOT, json!({})), "playback"),
        (
            call(
                2,
                method::SPEECH_RECOGNIZE,
                json!({"audio_base64": base64_encode(b"x"), "kind": "wav"}),
            ),
            "speech",
        ),
        (call(3, method::MODEL_CATALOG, json!({})), "model_catalog"),
        (call(4, method::CONFIG_GET, json!({})), "config"),
        (
            call(5, method::CONFIG_PATCH, json!({"patch": {"a": 1}})),
            "config",
        ),
        (call(6, method::APP_OPEN_SESSION, json!({})), "app"),
        (call(7, method::SESSION_SAY, json!({"text": "hi"})), "say"),
    ] {
        let response = dispatch_call(&caps, &hub, "desk-pet", &request);
        assert_error(&response, error_code::CAPABILITY_UNAVAILABLE);
        let message = &response.error.as_ref().unwrap().message;
        assert!(
            message.contains(label) || label == "config",
            "缺能力提示应点名：{message}"
        );
    }
}

#[test]
fn playback_snapshot_maps_reading_fields() {
    let caps = Capabilities {
        playback: Some(ModPlayback::new(|| PlaybackReading {
            playback_active: true,
            mouth_level: Some(0.42),
        })),
        ..Capabilities::default()
    };
    let response = dispatch_call(
        &caps,
        &hub(),
        "desk-pet",
        &call(1, method::PLAYBACK_SNAPSHOT, json!({})),
    );
    assert!(response.ok, "{response:?}");
    assert_eq!(response.result["active"], true);
    let mouth = response.result["mouth"].as_f64().unwrap();
    assert!((mouth - 0.42).abs() < 1e-6);
}

#[test]
fn speech_success_and_stable_error_prefix() {
    let ok_caps = Capabilities {
        speech: Some(ModSpeechRecognizer::new(|_req: SpeechRequest| {
            Ok("你好。".to_string())
        })),
        ..Capabilities::default()
    };
    let response = dispatch_call(
        &ok_caps,
        &hub(),
        "desk-pet",
        &call(
            1,
            method::SPEECH_RECOGNIZE,
            json!({"audio_base64": base64_encode(b"RIFF"), "kind": "wav"}),
        ),
    );
    assert!(response.ok, "{response:?}");
    assert_eq!(response.result["text"], "你好。");

    let err_caps = Capabilities {
        speech: Some(ModSpeechRecognizer::new(|_req: SpeechRequest| {
            Err(SpeechError::Upstream {
                code: "asr_upstream_401".to_string(),
            })
        })),
        ..Capabilities::default()
    };
    let response = dispatch_call(
        &err_caps,
        &hub(),
        "desk-pet",
        &call(
            2,
            method::SPEECH_RECOGNIZE,
            json!({"audio_base64": base64_encode(b"RIFF"), "kind": "ogg"}),
        ),
    );
    assert_error(&response, error_code::SPEECH_FAILED);
    let message = &response.error.as_ref().unwrap().message;
    assert!(message.starts_with("asr_upstream_error："), "{message}");
    assert!(message.contains("asr_upstream_401"), "{message}");
}

#[test]
fn speech_rejects_bad_container_and_bad_base64_without_upstream() {
    let caps = Capabilities {
        speech: Some(ModSpeechRecognizer::new(|_req: SpeechRequest| {
            panic!("参数不合法时不得调用上游识别")
        })),
        ..Capabilities::default()
    };
    let bad_kind = dispatch_call(
        &caps,
        &hub(),
        "desk-pet",
        &call(
            1,
            method::SPEECH_RECOGNIZE,
            json!({"audio_base64": base64_encode(b"x"), "kind": "mp3"}),
        ),
    );
    assert_error(&bad_kind, error_code::SPEECH_FAILED);
    assert!(
        bad_kind
            .error
            .as_ref()
            .unwrap()
            .message
            .starts_with("asr_invalid_input："),
        "{:?}",
        bad_kind.error
    );
    let bad_base64 = dispatch_call(
        &caps,
        &hub(),
        "desk-pet",
        &call(
            2,
            method::SPEECH_RECOGNIZE,
            json!({"audio_base64": "!!!!", "kind": "wav"}),
        ),
    );
    assert_error(&bad_base64, error_code::SPEECH_FAILED);
    assert!(
        bad_base64
            .error
            .as_ref()
            .unwrap()
            .message
            .starts_with("asr_invalid_input：")
    );
    // 容器类型映射本身也验一次（wav / ogg 都能走到识别）。
    let kinds = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorder = Arc::clone(&kinds);
    let caps = Capabilities {
        speech: Some(ModSpeechRecognizer::new(move |req: SpeechRequest| {
            recorder.lock().unwrap().push(req.audio_kind);
            Ok(String::new())
        })),
        ..Capabilities::default()
    };
    for kind in ["wav", "ogg"] {
        let _ = dispatch_call(
            &caps,
            &hub(),
            "desk-pet",
            &call(
                3,
                method::SPEECH_RECOGNIZE,
                json!({"audio_base64": base64_encode(b"x"), "kind": kind}),
            ),
        );
    }
    assert_eq!(
        *kinds.lock().unwrap(),
        vec![SpeechAudio::Wav, SpeechAudio::OggOpus]
    );
}

#[test]
fn model_catalog_maps_root_and_entries() {
    let caps = Capabilities {
        model_catalog: Some(ModModelCatalog::new(|| {
            Some(ModelCatalog {
                root: PathBuf::from("/tmp/assets/models"),
                builtin_rel_path: "bai/runtime/bai.model3.json".to_string(),
                entries: vec![ModelCatalogEntry {
                    name: "白".to_string(),
                    rel_path: "bai/runtime/bai.model3.json".to_string(),
                }],
            })
        })),
        ..Capabilities::default()
    };
    let response = dispatch_call(
        &caps,
        &hub(),
        "desk-pet",
        &call(1, method::MODEL_CATALOG, json!({})),
    );
    assert!(response.ok, "{response:?}");
    assert_eq!(response.result["root"], "/tmp/assets/models");
    assert_eq!(
        response.result["builtin_rel_path"],
        "bai/runtime/bai.model3.json"
    );
    assert_eq!(response.result["entries"][0]["name"], "白");

    // 能力在但目录读不到 → model_unavailable（与「没注入」区分）。
    let missing = Capabilities {
        model_catalog: Some(ModModelCatalog::new(|| None)),
        ..Capabilities::default()
    };
    let response = dispatch_call(
        &missing,
        &hub(),
        "desk-pet",
        &call(2, method::MODEL_CATALOG, json!({})),
    );
    assert_error(&response, error_code::MODEL_UNAVAILABLE);
}

#[test]
fn config_get_and_patch_map_results_and_rejection() {
    let caps = Capabilities {
        config_get: Some(Arc::new(|id: &str| json!({"skin": format!("{id}-skin")}))),
        config_patch: Some(Arc::new(|_id: &str, patch: Value| {
            if patch.get("bad").is_some() {
                ConfigPatchOutcome::Rejected("测试拒绝".to_string())
            } else {
                ConfigPatchOutcome::Accepted {
                    seq: 3,
                    confirmed_version: 3,
                }
            }
        })),
        ..Capabilities::default()
    };
    let response = dispatch_call(
        &caps,
        &hub(),
        "desk-pet",
        &call(1, method::CONFIG_GET, json!({})),
    );
    assert!(response.ok);
    assert_eq!(response.result["config"]["skin"], "desk-pet-skin");

    let accepted = dispatch_call(
        &caps,
        &hub(),
        "desk-pet",
        &call(2, method::CONFIG_PATCH, json!({"patch": {"topmost": true}})),
    );
    assert!(accepted.ok, "{accepted:?}");
    assert_eq!(accepted.result["seq"], 3);
    assert_eq!(accepted.result["confirmed_version"], 3);

    let rejected = dispatch_call(
        &caps,
        &hub(),
        "desk-pet",
        &call(3, method::CONFIG_PATCH, json!({"patch": {"bad": 1}})),
    );
    assert_error(&rejected, error_code::CONFIG_REJECTED);
    // patch 不是对象 → config_rejected（不调实现）。
    let not_object = dispatch_call(
        &caps,
        &hub(),
        "desk-pet",
        &call(4, method::CONFIG_PATCH, json!({"patch": 1})),
    );
    assert_error(&not_object, error_code::CONFIG_REJECTED);
}

#[test]
fn app_open_session_maps_url_and_unavailable() {
    let caps = Capabilities {
        app_open_session: Some(Arc::new(|| Some("http://127.0.0.1:1/app/".to_string()))),
        ..Capabilities::default()
    };
    let response = dispatch_call(
        &caps,
        &hub(),
        "desk-pet",
        &call(1, method::APP_OPEN_SESSION, json!({})),
    );
    assert!(response.ok);
    assert_eq!(response.result["opened"], true);
    assert_eq!(response.result["url"], "http://127.0.0.1:1/app/");

    let unavailable = Capabilities {
        app_open_session: Some(Arc::new(|| None)),
        ..Capabilities::default()
    };
    let response = dispatch_call(
        &unavailable,
        &hub(),
        "desk-pet",
        &call(2, method::APP_OPEN_SESSION, json!({})),
    );
    assert_error(&response, error_code::APP_UNAVAILABLE);
}

#[test]
fn session_say_maps_accepted_flag() {
    let caps = Capabilities {
        say: Some(Arc::new(|text: String| text == "好")),
        ..Capabilities::default()
    };
    let yes = dispatch_call(
        &caps,
        &hub(),
        "desk-pet",
        &call(1, method::SESSION_SAY, json!({"text": "好"})),
    );
    assert!(yes.ok);
    assert_eq!(yes.result["accepted"], true);
    let no = dispatch_call(
        &caps,
        &hub(),
        "desk-pet",
        &call(2, method::SESSION_SAY, json!({"text": "不好"})),
    );
    assert!(no.ok);
    assert_eq!(no.result["accepted"], false);
    let bad = dispatch_call(
        &caps,
        &hub(),
        "desk-pet",
        &call(3, method::SESSION_SAY, json!({"text": 1})),
    );
    assert_error(&bad, error_code::BAD_REQUEST);
}

#[test]
fn event_snapshot_returns_hub_authority() {
    let hub = hub();
    hub.publish(
        FrontendEventKind::UserLine {
            text: "hi".to_string(),
        },
        3,
        Some("session-1".to_string()),
        Some(5),
    );
    hub.publish(
        FrontendEventKind::VoiceStarted,
        3,
        Some("session-1".to_string()),
        Some(5),
    );
    let caps = Capabilities::default();
    let response = dispatch_call(
        &caps,
        &hub,
        "desk-pet",
        &call(9, method::EVENT_SNAPSHOT, json!({})),
    );
    assert!(response.ok, "{response:?}");
    assert_eq!(response.result["last_seq"], 2);
    assert_eq!(response.result["epoch"], 3);
    assert_eq!(response.result["session"], "session-1");
    assert_eq!(response.result["turn"], 5);
    assert_eq!(response.result["voice_active"], true);
}
