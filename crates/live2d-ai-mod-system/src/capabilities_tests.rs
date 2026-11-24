//! [`capabilities`](super) 模块的单测（拆分文件保持源码 ≤500 行门禁口径）。

use super::*;

#[test]
fn playback_disabled_reads_idle_silence() {
    let p = ModPlayback::disabled();
    assert!(!p.enabled());
    assert_eq!(
        p.read(),
        PlaybackReading {
            playback_active: false,
            mouth_level: None
        }
    );
}

#[test]
fn playback_reads_the_injected_source() {
    let p = ModPlayback::new(|| PlaybackReading {
        playback_active: true,
        mouth_level: Some(0.5),
    });
    assert!(p.enabled());
    assert_eq!(
        p.read(),
        PlaybackReading {
            playback_active: true,
            mouth_level: Some(0.5),
        }
    );
}

#[test]
fn speech_disabled_is_unconfigured() {
    let s = ModSpeechRecognizer::disabled();
    assert!(!s.enabled());
    let err = s
        .recognize(SpeechRequest {
            audio: vec![1, 2, 3],
            audio_kind: SpeechAudio::Wav,
        })
        .expect_err("未注入必须失败");
    assert_eq!(err, SpeechError::Unconfigured);
    assert_eq!(err.code(), "asr_unconfigured");
}

#[test]
fn speech_forwards_to_the_injected_worker() {
    let s = ModSpeechRecognizer::new(|req| {
        assert_eq!(req.audio_kind, SpeechAudio::Wav);
        Ok("识别文本".to_string())
    });
    let text = s
        .recognize(SpeechRequest {
            audio: b"RIFF".to_vec(),
            audio_kind: SpeechAudio::Wav,
        })
        .expect("注入实现应成功");
    assert_eq!(text, "识别文本");
}

#[test]
fn speech_error_codes_are_stable() {
    let cases = [
        (SpeechError::Unconfigured, "asr_unconfigured"),
        (SpeechError::InvalidInput, "asr_invalid_input"),
        (SpeechError::TooLarge, "asr_too_large"),
        (SpeechError::TooLong, "asr_too_long"),
        (
            SpeechError::Upstream {
                code: "asr_upstream_401".to_string(),
            },
            "asr_upstream_error",
        ),
        (SpeechError::Unreachable, "asr_upstream_unreachable"),
    ];
    for (err, code) in cases {
        assert_eq!(err.code(), code);
    }
}

#[test]
fn model_catalog_disabled_yields_none() {
    let c = ModModelCatalog::disabled();
    assert!(!c.enabled());
    assert!(c.catalog().is_none());
}

#[test]
fn model_catalog_returns_snapshot_verbatim() {
    let want = ModelCatalog {
        root: PathBuf::from("/models"),
        builtin_rel_path: "bai/runtime/bai.model3.json".to_string(),
        entries: vec![ModelCatalogEntry {
            name: "bai".to_string(),
            rel_path: "bai/runtime/bai.model3.json".to_string(),
        }],
    };
    let c = ModModelCatalog::new(move || Some(want.clone()));
    assert_eq!(
        c.catalog(),
        Some(ModelCatalog {
            root: PathBuf::from("/models"),
            builtin_rel_path: "bai/runtime/bai.model3.json".to_string(),
            entries: vec![ModelCatalogEntry {
                name: "bai".to_string(),
                rel_path: "bai/runtime/bai.model3.json".to_string(),
            }],
        })
    );
}

#[test]
fn own_config_disabled_refuses_every_patch() {
    let w = ModOwnConfig::disabled();
    assert!(!w.enabled());
    assert!(
        w.submit(serde_json::json!({"skin": "a/b.model3.json"}))
            .is_none()
    );
    assert_eq!(w.status(), OwnConfigStatus::default());
}

#[test]
fn own_config_submits_and_reports_status() {
    let state = std::sync::Arc::new(std::sync::Mutex::new((0u32, 0u64, None::<String>)));
    let w = ModOwnConfig::new(
        "desk-pet",
        {
            let state = std::sync::Arc::clone(&state);
            move |id, patch| {
                assert_eq!(id, "desk-pet");
                assert!(patch.get("skin").is_some());
                let mut g = state.lock().unwrap();
                g.0 += 1;
                Some(g.1 + 1) // 分配下一个提交序号（从 1 起）
            }
        },
        {
            let state = std::sync::Arc::clone(&state);
            move |id| {
                assert_eq!(id, "desk-pet");
                let s = state.lock().unwrap();
                OwnConfigStatus {
                    pending: s.0,
                    confirmed_version: s.1,
                    last_error: s.2.clone(),
                }
            }
        },
    );
    assert!(w.enabled());
    assert_eq!(
        w.submit(serde_json::json!({"skin": "x/y.model3.json"})),
        Some(1)
    );
    assert_eq!(w.status().pending, 1);
    assert_eq!(w.status().confirmed_version, 0);
    // 未注入账本的宿主：ledger() 明确返回 None（不伪造逐笔终态）。
    assert_eq!(w.ledger(), None);
}

/// M1R4：逐笔终态账本的三态/过窗判定（集中 helper，Mod 不必自行解释）。
#[test]
fn own_config_ledger_classifies_every_seq() {
    let ledger = OwnConfigLedger {
        // 单在飞：pending=1 时唯一合法的「下一笔」= 21。
        pending: 1,
        settled_upto: 20,
        recent: vec![
            OwnConfigSettlement {
                seq: 18,
                error: Some("磁盘只读".to_string()),
            },
            OwnConfigSettlement {
                seq: 19,
                error: None,
            },
            OwnConfigSettlement {
                seq: 20,
                error: None,
            },
        ],
    };
    assert_eq!(
        ledger.outcome(18),
        OwnConfigOutcome::Failed("磁盘只读".to_string())
    );
    assert_eq!(ledger.outcome(19), OwnConfigOutcome::Succeeded);
    // 21 == settled_upto+1 且 pending=1：在飞。
    assert_eq!(ledger.outcome(21), OwnConfigOutcome::InFlight);
    // 22 更远：从未受理 → 不可追溯。
    assert_eq!(ledger.outcome(22), OwnConfigOutcome::Untraceable);
    // 17 <= settled_upto 且已出窗：不可追溯（不得猜成功/失败）。
    assert_eq!(ledger.outcome(17), OwnConfigOutcome::Untraceable);
}

/// M1R4R：`InFlight` 只在「pending==1 且 seq == settled_upto+1」成立；
/// 未来更远的号与 pending=0 的未来号都不可追溯（不得虚报在飞）。
#[test]
fn own_config_ledger_reports_inflight_only_for_the_next_pending_seq() {
    // 默认（从未提交、无在飞）。
    let empty = OwnConfigLedger::default();
    assert_eq!(empty.outcome(1), OwnConfigOutcome::Untraceable);

    // pending=0、settled_upto=17：18 是未来号但未被受理。
    let idle = OwnConfigLedger {
        pending: 0,
        settled_upto: 17,
        recent: Vec::new(),
    };
    assert_eq!(idle.outcome(18), OwnConfigOutcome::Untraceable);

    // pending=1、settled_upto=17：只有 18 是在飞；19 更远 → 不可追溯。
    let busy = OwnConfigLedger {
        pending: 1,
        settled_upto: 17,
        recent: Vec::new(),
    };
    assert_eq!(busy.outcome(18), OwnConfigOutcome::InFlight);
    assert_eq!(busy.outcome(19), OwnConfigOutcome::Untraceable);
    // 已落定但出窗 → 不可追溯。
    assert_eq!(busy.outcome(16), OwnConfigOutcome::Untraceable);
}

#[test]
fn own_config_ledger_is_injected_through_new_with_ledger() {
    let w = ModOwnConfig::new_with_ledger(
        "desk-pet",
        |_, _| Some(1),
        |_| OwnConfigStatus::default(),
        |id| {
            assert_eq!(id, "desk-pet");
            OwnConfigLedger {
                pending: 1,
                settled_upto: 0,
                recent: Vec::new(),
            }
        },
    );
    let ledger = w.ledger().expect("账本已注入");
    assert_eq!(ledger.outcome(1), OwnConfigOutcome::InFlight);
    assert_eq!(w.status(), OwnConfigStatus::default());
}

#[test]
fn app_launcher_disabled_opens_nothing() {
    let l = ModAppLauncher::disabled();
    assert!(!l.enabled());
    assert_eq!(l.open(), None);
}

#[test]
fn app_launcher_returns_the_opened_url() {
    let l = ModAppLauncher::new(|| Some("http://127.0.0.1:18080/app/".to_string()));
    assert_eq!(l.open().as_deref(), Some("http://127.0.0.1:18080/app/"));
    // 端口未就绪的宿主实现：
    let not_ready = ModAppLauncher::new(|| None);
    assert_eq!(not_ready.open(), None);
}
