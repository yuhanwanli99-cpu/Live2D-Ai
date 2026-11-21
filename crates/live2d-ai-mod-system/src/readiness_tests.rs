//! [`readiness`](super) 模块的单测（拆分文件保持源码 ≤500 行门禁口径）。

use std::time::Duration;

use super::*;

#[test]
fn disabled_readiness_never_becomes_ready() {
    let r = HostReadiness::disabled();
    assert!(!r.enabled());
    assert_eq!(r.try_ready(), None);
    assert_eq!(r.wait_ready(Duration::from_millis(50)), None);
}

#[test]
fn disabled_signal_publish_is_a_noop() {
    let s = HostReadinessSignal::disabled();
    s.publish(8080);
    // 无接收端也无 panic；语义上没有 Mod 在等，这条通知不承载任何东西。
}

#[test]
fn wait_before_publish_times_out() {
    let (r, s) = readiness_channel();
    assert!(r.enabled());
    assert_eq!(r.try_ready(), None);
    assert_eq!(r.wait_ready(Duration::from_millis(80)), None);
    s.publish(18080);
}

#[test]
fn publish_unblocks_the_waiter() {
    let (r, s) = readiness_channel();
    let waiter = std::thread::spawn(move || r.wait_ready(Duration::from_secs(5)));
    std::thread::sleep(Duration::from_millis(30));
    s.publish(9100);
    assert_eq!(waiter.join().unwrap(), Some(HostReady { port: 9100 }));
}

#[test]
fn publish_is_idempotent_first_port_wins() {
    let (r, s) = readiness_channel();
    s.publish(1000);
    s.publish(2000);
    assert_eq!(r.try_ready(), Some(HostReady { port: 1000 }));
    // 已就绪后再等：立刻返回第一次发布的事实，不再阻塞。
    assert_eq!(
        r.wait_ready(Duration::from_millis(0)),
        Some(HostReady { port: 1000 })
    );
}

#[test]
fn try_ready_after_publish_on_another_thread() {
    let (r, s) = readiness_channel();
    let publisher = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        s.publish(77);
    });
    publisher.join().unwrap();
    assert_eq!(r.try_ready(), Some(HostReady { port: 77 }));
}
