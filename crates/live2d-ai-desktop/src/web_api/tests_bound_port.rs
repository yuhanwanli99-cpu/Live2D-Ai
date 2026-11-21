//! `start_server` 实际端口解析的回归（M1R，desk-pet 拆分）。

use super::actual_bound_port;

#[test]
fn actual_bound_port_prefers_the_kernel_assigned_port() {
    use std::net::SocketAddr;
    // `--http-port 0` → 内核分配（如 49152）：必须报真实端口，不是 0。
    let ip: SocketAddr = "127.0.0.1:49152".parse().unwrap();
    let bound = tiny_http::ListenAddr::from(ip);
    assert_eq!(actual_bound_port(&bound, 0), 49152);
    // 正常路径：请求端口 == 实际端口。
    let ip: SocketAddr = "127.0.0.1:18080".parse().unwrap();
    let bound = tiny_http::ListenAddr::from(ip);
    assert_eq!(actual_bound_port(&bound, 18080), 18080);
}

/// M1R2 e2e：`--http-port 0`（内核分配）下，Origin/WS 安全上下文必须用
/// **实际绑定端口**。旧 bug：`SecurityContext` 拿的是请求端口 0 → 同源
/// Origin `http://127.0.0.1:<实际端口>` 被判成跨端口 → WS 握手 403。
///
/// 真实起 `start_server`（阻塞线程，测试进程退出时一并回收）→ readiness
/// 拿实际端口 → 带**同源 Origin** 的 WS 升级握手必须回 101。
#[test]
fn ws_handshake_with_same_origin_succeeds_on_kernel_assigned_port() {
    use std::io::{Read as _, Write as _};
    use std::time::Duration;

    let (readiness, signal) = live2d_ai_mod_system::readiness_channel();
    let ctx = super::ServerContext::new(
        live2d_ai_runtime::AppSettings::default(),
        "/tmp/m1r2-bound-port.toml".into(),
        None,
    )
    .with_readiness_signal(signal);

    std::thread::spawn(move || {
        // run_request_loop 会阻塞到测试进程退出；返回值（Err = 绑定失败）
        // 由 readiness 超时兜底暴露，这里不 join。
        let _ = super::start_server(ctx, 0);
    });

    let ready = readiness
        .wait_ready(Duration::from_secs(10))
        .expect("start_server 必须在限期内 bind 并发布实际端口");
    assert!(ready.port > 0, "内核分配的实际端口不为 0");

    // 同源 Origin 的 WS 升级：期望 101（安全上下文端口正确时才放行）。
    let mut stream =
        std::net::TcpStream::connect(("127.0.0.1", ready.port)).expect("connect to bound port");
    let key = tungstenite::handshake::client::generate_key();
    let req = format!(
        "GET /ws/runtime HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nOrigin: http://127.0.0.1:{}\r\n\r\n",
        ready.port, ready.port
    );
    stream
        .write_all(req.as_bytes())
        .expect("write upgrade request");
    stream.flush().expect("flush");
    let mut buf = [0u8; 1024];
    let n = stream.read(&mut buf).unwrap_or(0);
    let head = String::from_utf8_lossy(&buf[..n]);
    assert!(
        head.starts_with("HTTP/1.1 101"),
        "同源 Origin 必须放行（101）；安全上下文若拿了请求端口 0 会回 403。got: {head}"
    );
}
