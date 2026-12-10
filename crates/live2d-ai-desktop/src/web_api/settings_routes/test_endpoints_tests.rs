use std::cell::Cell;

use tiny_http::{Method, Server};

use super::super::tests::sample;
use super::*;

const TEST_KEY_ENV: &str = "LIVE2D_AI_TEST_PROBE_KEY";
const TEST_KEY: &str = "live2d-ai-test-probe";
const TEST_VOICE: &str = "test-voice";

fn deepseek_cloud_settings(base_url: &str) -> AppSettings {
    let mut settings = sample();
    settings.tts.provider = TtsProvider::DeepSeek;
    settings.tts.mode = TtsMode::Cloud;
    settings.tts.base_url = base_url.to_string();
    settings.tts.api_key_env = Some(TEST_KEY_ENV.to_string());
    settings.tts.voice = TEST_VOICE.to_string();
    settings
}

fn probe_deepseek_cloud(base_url: &str, status: u16) -> TestOutcome {
    let settings = deepseek_cloud_settings(base_url);
    let server = Server::http("127.0.0.1:0").expect("启动回环探针服务");
    let endpoint = format!("http://{}/v1/models", server.server_addr());
    std::thread::scope(|scope| {
        let response = scope.spawn(|| {
            let request = server
                .recv_timeout(Duration::from_secs(3))
                .expect("接收探针请求")
                .expect("应收到探针请求");
            assert_eq!(request.method(), &Method::Get);
            assert_eq!(request.url(), "/v1/models");
            assert_eq!(
                request
                    .headers()
                    .iter()
                    .find(|header| header.field.equiv("Authorization"))
                    .map(|header| header.value.as_str()),
                Some("Bearer live2d-ai-test-probe")
            );
            request
                .respond(Response::from_string("探针响应").with_status_code(StatusCode(status)))
                .expect("发送探针响应");
        });
        let out = run_tts_test_with(
            &settings,
            Some(2_000),
            |name| {
                assert_eq!(name, Some(TEST_KEY_ENV));
                Some(TEST_KEY.to_string())
            },
            |url, key| {
                assert_eq!(url, "https://api.deepseek.com/v1/models");
                assert_eq!(key, TEST_KEY);
                endpoint
            },
        );
        response.join().expect("回环探针服务");
        out
    })
}

#[test]
fn deepseek_cloud_probe_uses_official_endpoint_regardless_of_base_url() {
    for base_url in ["http://127.0.0.1:8011/v1", ""] {
        let out = probe_deepseek_cloud(base_url, 200);
        assert!(out.ok, "{out:?}");
        assert_eq!(out.model_echo.as_deref(), Some(TEST_VOICE));
        assert!(out.latency_ms.is_some());
    }
}

#[test]
fn deepseek_cloud_probe_requires_key_before_resolving_or_sending() {
    let server = Server::http("127.0.0.1:0").expect("启动回环探针服务");
    let base_url = format!("http://{}/v1", server.server_addr());
    let settings = deepseek_cloud_settings(&base_url);
    let endpoint_calls = Cell::new(0);

    for key in [None, Some("")] {
        let out = run_tts_test_with(
            &settings,
            Some(200),
            |_| key.map(str::to_string),
            |_, _| {
                endpoint_calls.set(endpoint_calls.get() + 1);
                format!("{base_url}/models")
            },
        );
        assert!(!out.ok);
        assert_eq!(out.error.as_ref().map(|e| e.code), Some("auth_failed"));
        assert_eq!(endpoint_calls.get(), 0);
        let request_count = usize::from(
            server
                .recv_timeout(Duration::from_millis(50))
                .expect("检查探针请求数")
                .is_some(),
        );
        assert_eq!(request_count, 0);
    }
}

#[test]
fn deepseek_cloud_probe_classifies_upstream_errors() {
    for (status, code) in [(401, "auth_failed"), (500, "protocol_error")] {
        let out = probe_deepseek_cloud("", status);
        assert!(!out.ok);
        assert_eq!(out.error.as_ref().map(|e| e.code), Some(code));
    }
}

/// 通：2xx。
#[test]
fn probe_2xx_is_success() {
    let o = probe_outcome(200, "", 12, "skystar");
    assert!(o.ok);
    assert_eq!(o.latency_ms, Some(12));
    assert_eq!(o.model_echo.as_deref(), Some("skystar"));
    assert!(o.note.is_none(), "成功路径不带 note（默认不加噪音）");
}

/// 鉴权失败：可达但 key 不对——自检最该抓的一类，必须是失败且码精确。
#[test]
fn probe_401_403_is_auth_failed() {
    for s in [401u16, 403] {
        let o = probe_outcome(s, "no key", 5, "v");
        assert!(!o.ok);
        assert_eq!(o.error.as_ref().map(|e| e.code), Some("auth_failed"));
    }
}

/// **404 算通过**（附说明）。
///
/// 这条是本次修复的核心：上游回了响应就证明「可达」，而 `/models` 并非所有
/// 语音实现都提供。判失败就等于又造一个「自检说没通、实际能用」的假失败。
#[test]
fn probe_404_is_reachable_not_a_failure() {
    let o = probe_outcome(404, "not found", 8, "v");
    assert!(o.ok, "上游回话了就是可达：{o:?}");
    assert!(
        o.note.as_deref().is_some_and(|n| n.contains("可达")),
        "必须说明为什么算通过：{o:?}"
    );
}

/// 其余 4xx/5xx：可达但坏了，要带上响应片段（否则用户不知道坏在哪）。
#[test]
fn probe_other_errors_carry_detail() {
    let o = probe_outcome(500, "boom: model crashed", 9, "v");
    assert!(!o.ok);
    assert_eq!(o.error.as_ref().map(|e| e.code), Some("protocol_error"));
    assert!(
        o.error
            .as_ref()
            .is_some_and(|e| e.message.contains("model crashed")),
        "{o:?}"
    );
}

/// 响应体片段截断到 512 字符（错误体不该把响应撑爆 / 灌进日志）。
#[test]
fn probe_body_snippet_is_truncated() {
    let o = probe_outcome(500, &"x".repeat(5000), 1, "v");
    let msg = o.error.map(|e| e.message).unwrap_or_default();
    assert!(
        msg.chars().count() < 600,
        "响应片段未截断：{} 字符",
        msg.chars().count()
    );
}
