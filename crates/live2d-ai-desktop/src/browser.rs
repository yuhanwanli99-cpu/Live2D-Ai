//! Windows：系统浏览器只留给运行中的「回到网页」（[`open_app`]）。
//!
//! M1（2026-11-27）：监听成功**不再**打开浏览器。无窗是宿主的常规启动，
//! 不是环境变量开关。双击入口是 Flutter 启动器；本进程被它拉起后只听
//! loopback。Linux 的 `scripts/ignite.sh` 若仍自己打开浏览器，那是开发
//! 脚本，不在这里。
//!
//! 打开方式 = 系统 `cmd /C start`（`std::process::Command`，不新增依赖）。
//! 用 `start "" <url>`：`start` 会把**第一个带引号的参数**当成窗口标题，
//! 空标题才能保证 URL 被当成目标。

/// `cmd /C start "" <url>`：`start` 把第一个带引号参数当窗口标题，
/// 空标题才能保证 URL 被当成目标。返回是否成功 spawn（不等待浏览器退出）。
fn spawn_start(url: &str) -> bool {
    match std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn()
    {
        Ok(child) => {
            tracing::info!(pid = child.id(), %url, "已用系统默认浏览器打开页面");
            true
        }
        Err(err) => {
            tracing::warn!(%url, "打开默认浏览器失败（{err}）；请手动访问该地址");
            false
        }
    }
}

/// 监听成功后打开 `GET /` 的机械动作。
///
/// [`crate::host_layout::opens_browser_on_listen`] 恒为 false，所以
/// `start_server` 的调用进不来。门本身不是环境变量。
pub fn open_launcher_after_listen(port: u16) {
    let _ = spawn_start(&crate::host_layout::launcher_url(port));
}

/// 「回到网页」：右键菜单 / `mode=web` 触发。这是运行中的用户动作，
/// 不是启动器。刻意用 `/app/` 而不是 `GET /`：不重跑网页回退页的预加载。
/// 单元测试里 `desk_pet::mode::apply` 走纯决策分支，不会调到它。
#[cfg_attr(test, allow(dead_code))]
pub fn open_app(port: u16) {
    let _ = spawn_start(&crate::host_layout::app_url(port));
}
