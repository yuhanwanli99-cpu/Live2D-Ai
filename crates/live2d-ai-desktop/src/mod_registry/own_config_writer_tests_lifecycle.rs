//! [`own_config_writer`](super) 的**生命周期**测试族（M1R3 拆分文件：
//! 主测试文件回到 ≤500 行棘轮内）。
//!
//! 覆盖：生产形状（HostChannels → writer 强持、writer → Weak registry）
//! teardown、简化夹具 teardown、全局 Weak 槽、未 attach 退出。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::tests::{registry_with_test_mod, wait_confirmed};
use super::*;
use crate::mod_registry::HostChannels;
use crate::mod_registry::tests_support::FACTORIES;

/// M1R3：**生产形状**的 writer 生命周期闭合——registry 经 `HostChannels`
/// 强持有 writer Arc（正是 cli_entry 的装配形状），writer 线程持 Weak
/// registry。拆除 registry → HostChannels → writer Arc → 0 → 入队端全关
/// → 线程退出。旧实现 writer 持 `Arc<ModRegistry>` 成环：即便宿主拆除
/// registry，writer 线程也把它钉死，入队端永不关闭、线程永不退出——
/// 简化夹具测不出这条环，必须用真实 HostChannels 形状。
#[rustfmt::skip]
#[test]
fn writer_thread_exits_with_production_host_channels_shape() {
    let writer = OwnConfigWriter::spawn();
    let registry = Arc::new(Mutex::new(
        ModRegistry::new(FACTORIES, &serde_json::json!({}))
            .with_host_channels(HostChannels {
                say: Arc::new(|_| true),
                apply_settings: Arc::new(|_| true),
                config_path: String::new(),
                read_settings: Arc::new(|| serde_json::json!({})),
                session_prompts: live2d_ai_mod_system::ModSessionPrompts::disabled(),
                cues: Arc::new(|_| false),
                readiness: live2d_ai_mod_system::HostReadiness::disabled(),
                frontend_events: live2d_ai_mod_system::FrontendEvents::disabled(),
                playback: live2d_ai_mod_system::ModPlayback::disabled(),
                speech: live2d_ai_mod_system::ModSpeechRecognizer::disabled(),
                model_catalog: live2d_ai_mod_system::ModModelCatalog::disabled(),
                own_config: Arc::clone(&writer), // 生产形状：registry → HostChannels → writer（强）
                app_launcher: live2d_ai_mod_system::ModAppLauncher::disabled(),
            }),
    ));
    writer.attach(Arc::clone(&registry));
    let cap = writer.for_mod("test");
    assert_eq!(cap.submit(serde_json::json!({"x": 1})), Some(1));
    wait_confirmed(&writer, "test", 1);
    assert!(!writer.has_exited(), "宿主活着时线程必须在跑");

    let exited = writer.exit_flag();
    // 拆除：能力句柄（tx）、服务句柄、registry（唯一强持 writer 的地方）。
    drop(cap);
    drop(writer);
    drop(registry);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !exited.load(std::sync::atomic::Ordering::Acquire) {
        assert!(
            std::time::Instant::now() < deadline,
            "生产形状拆除后 writer 线程 5s 内未退出（持有环未断）"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// M1R2：writer 生命周期闭合——简化夹具（无 HostChannels）下宿主拆除后
/// 生产线程必须**真的退出**（`has_exited`）。M1R3 补充：生产形状的环由
/// `writer_thread_exits_with_production_host_channels_shape` 单独锁定。
#[test]
fn writer_thread_exits_when_host_tears_down() {
    let registry = registry_with_test_mod(serde_json::json!({}));
    let writer = OwnConfigWriter::spawn();
    writer.attach(Arc::clone(&registry));
    let cap = writer.for_mod("test");
    assert_eq!(cap.submit(serde_json::json!({"x": 1})), Some(1));
    wait_confirmed(&writer, "test", 1);
    assert!(!writer.has_exited(), "宿主活着时线程必须在跑");

    // 拆除：所有入队端全 drop——`cap`（for_mod 能力，生产里随 registry 的
    // HostChannels 存活）、registry、服务句柄——之后 tx 全部关闭 → 队列
    // 通道关闭 → 线程退出。退出标志拿独立句柄（不持任何入队端），
    // drop 之后仍可观测。
    let exited = writer.exit_flag();
    drop(cap);
    drop(writer);
    drop(registry);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !exited.load(std::sync::atomic::Ordering::Acquire) {
        assert!(
            std::time::Instant::now() < deadline,
            "writer 线程在宿主拆除后 5s 内未退出（生命周期未闭合）"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// M1R3：全局安装点持 **Weak**——不 uninstall、仅 drop 本地句柄，writer
/// 线程也必须退出（旧 `Mutex<Option<Arc>>` 强持版会把线程钉到进程退出）；
/// 死 Weak 升级失败 → `NotInstalled`（宿主已拆除，desk_pet 直写回退合法）。
#[test]
fn global_writer_slot_is_weak_not_owning() {
    let _gate = crate::test_globals::lock();
    let writer = OwnConfigWriter::spawn();
    install_global(Arc::clone(&writer));
    let exited = writer.exit_flag();
    assert!(
        !exited.load(std::sync::atomic::Ordering::Acquire),
        "装着时线程在跑"
    );
    // Weak 槽不持强引用：仅 drop 本地句柄 → writer Arc 0 → 线程退出。
    drop(writer);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !exited.load(std::sync::atomic::Ordering::Acquire) {
        assert!(
            std::time::Instant::now() < deadline,
            "Weak 全局槽不得持有 writer（否则线程永不退出）"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    // 清理 + 死 Weak 语义：升级失败 → NotInstalled。
    uninstall_global();
    assert_eq!(
        submit_global("test", serde_json::json!({"a": 1})),
        GlobalSubmit::NotInstalled
    );
}

#[test]
fn writer_exits_quietly_when_host_never_attaches() {
    // 服务句柄全部 drop → 握手 channel 关闭 → 线程退出（不悬挂、不 panic）。
    let writer = OwnConfigWriter::spawn();
    let exited = writer.exit_flag();
    drop(writer);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !exited.load(std::sync::atomic::Ordering::Acquire) {
        assert!(
            std::time::Instant::now() < deadline,
            "未 attach 的 writer 线程在句柄 drop 后 5s 内未退出"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
