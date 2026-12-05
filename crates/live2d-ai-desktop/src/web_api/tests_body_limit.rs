//! C1（2026-12-06）：通用 JSON body 上限与读取失败的**真实 HTTP 负向测试**。
//!
//! 之前 read_body_from_request 用 take(1 MiB) 静默截断、忽略 I/O 错误、非 UTF-8
//! 变空串：调用方只能看到一个莫名其妙的 400，且超大请求会把正文留在连接里。
//! 现在必须在**真实监听端口**上看到明确的 413 / 400 与稳定错误码。

use std::io::{Read as _, Write as _};
use std::time::Duration;

fn start_test_server() -> u16 {
    let (readiness, signal) = live2d_ai_mod_system::readiness_channel();
    let ctx = super::ServerContext::new(
        live2d_ai_runtime::AppSettings::default(),
        "/tmp/c1-body-limit.toml".into(),
        None,
    )
    .with_readiness_signal(signal);
    std::thread::spawn(move || {
        // 测试进程退出时一并回收；绑定失败由 readiness 超时暴露。
        let _ = super::start_server(ctx, 0);
    });
    readiness
        .wait_ready(Duration::from_secs(10))
        .expect("start_server 必须在限期内 bind 并发布实际端口")
        .port
}

/// 发一条原始 HTTP 请求并读回全部响应（Connection: close，读到 EOF）。
fn raw_request(port: u16, head: &str, body: &[u8]) -> String {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .expect("set read timeout");
    stream.write_all(head.as_bytes()).expect("write head");
    if !body.is_empty() {
        stream.write_all(body).expect("write body");
    }
    stream.flush().expect("flush");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).expect("read response");
    String::from_utf8_lossy(&response).into_owned()
}

#[test]
fn oversized_json_body_is_rejected_with_413_not_truncated() {
    let port = start_test_server();
    let body_len = 1024 * 1024 + 1;
    let body = vec![b'a'; body_len];
    let head = format!(
        "POST /api/v1/chat HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {body_len}\r\nConnection: close\r\n\r\n"
    );
    let response = raw_request(port, &head, &body);
    assert!(
        response.starts_with("HTTP/1.1 413"),
        "超出 1 MiB 必须 413（不能截断后交给 handler）；got: {}",
        response.lines().next().unwrap_or("<empty>")
    );
    assert!(
        response.contains("body_too_large"),
        "错误体必须带稳定码 body_too_large；got: {response}"
    );
}

#[test]
fn invalid_utf8_json_body_is_rejected_with_400() {
    let port = start_test_server();
    let body = [0xff_u8, 0xfe, 0x00, 0x01];
    let head = format!(
        "POST /api/v1/chat HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let response = raw_request(port, &head, &body);
    assert!(
        response.starts_with("HTTP/1.1 400"),
        "非 UTF-8 正文必须 400；got: {}",
        response.lines().next().unwrap_or("<empty>")
    );
    assert!(
        response.contains("body_not_utf8"),
        "错误体必须带稳定码 body_not_utf8；got: {response}"
    );
}
