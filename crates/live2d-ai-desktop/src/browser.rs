//! Windows：系统浏览器只留给运行中的「回到网页」（[`open_app`]）。
//!
//! M1（2026-11-27）：监听成功**不再**打开浏览器。无窗是宿主的常规启动，
//! 不是环境变量开关。双击入口是 Flutter 启动器；本进程被它拉起后只听
//! loopback。Linux 的 `scripts/ignite.sh` 若仍自己打开浏览器，那是开发
//! 脚本，不在这里。
//!
#![allow(unsafe_code)]

use std::ffi::c_void;

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        window: *mut c_void,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
    ) -> isize;
}

fn open_url(url: &str) {
    let verb = [b'o' as u16, b'p' as u16, b'e' as u16, b'n' as u16, 0];
    let wide_url: Vec<_> = url.encode_utf16().chain([0]).collect();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            wide_url.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        )
    };
    if result <= 32 {
        tracing::warn!(%url, result, "打开默认浏览器失败，请手动访问该地址");
    }
}

/// 监听成功后打开 `GET /` 的机械动作。
///
/// [`crate::host_layout::opens_browser_on_listen`] 恒为 false，所以
/// `start_server` 的调用进不来。门本身不是环境变量。
pub fn open_launcher_after_listen(port: u16) {
    open_url(&crate::host_layout::launcher_url(port));
}

/// 「回到网页」：右键菜单 / `mode=web` 触发。这是运行中的用户动作，
/// 不是启动器。刻意用 `/app/` 而不是 `GET /`：不重跑网页回退页的预加载。
/// 单元测试里 `desk_pet::mode::apply` 走纯决策分支，不会调到它。
#[cfg_attr(test, allow(dead_code))]
pub fn open_app(port: u16) {
    open_url(&crate::host_layout::app_url(port));
}
