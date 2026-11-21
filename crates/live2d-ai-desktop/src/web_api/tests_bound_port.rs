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
