//! 原生会话拉起（app.open_session 的宿主实现，S6，2026-11-29）。
//!
//! 与 Flutter 启动器同一动作（shell/flutter/lib/launcher/launcher_io.dart 的
//! DesktopSessionOpener）：spawn 同目录 live2d-ai-launcher.exe，
//! 参数 --session --port <宿主端口>，detached、stdio 全 null。
//!
//! - **为什么要 detached**：会话窗的生命周期独立于宿主 HTTP 服务；宿主退出
//!   （或被替换）不该把会话窗一起带走，反过来会话窗也不该阻塞宿主。
//! - **为什么要 stdio null**：宿主 accept 循环不读它的管道；继承 stdout 会让
//!   会话窗的日志混进宿主日志，且 Windows 上管道句柄会阻止某些退出路径。
//! - **找不到 launcher 才退回 desktop.exe**：打包布局里两者同目录，老包可能
//!   只有 desktop；两条都找不到 = 如实返回 None（app_unavailable），不假装
//!   打开了什么。
//! - 非 Windows 没有原生会话窗（产品就是这个形态），如实返回 None。

use std::path::{Path, PathBuf};

/// 首选：Flutter 原生启动器（负责会话窗 / 舞台）。
pub(crate) const LAUNCHER_EXE: &str = "live2d-ai-launcher.exe";
/// 兜底：桌面宿主自身也接受 --session（老包只有它）。
pub(crate) const DESKTOP_EXE: &str = "live2d-ai-desktop.exe";

/// 同目录候选顺序（launcher 优先，desktop 兜底）。
pub(crate) fn program_candidates() -> [&'static str; 2] {
    [LAUNCHER_EXE, DESKTOP_EXE]
}

/// 在 dir 下按候选顺序挑第一个**存在**的程序（纯函数，单测注入 exists）。
pub(crate) fn pick_program(dir: &Path, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    program_candidates()
        .iter()
        .map(|name| dir.join(name))
        .find(|path| exists(path))
}

/// 原生会话进程参数（纯函数，单测钉住与 Flutter 启动器一致）。
pub(crate) fn session_args(port: u16) -> Vec<String> {
    vec![
        "--session".to_string(),
        "--port".to_string(),
        port.to_string(),
    ]
}

/// 拉起原生会话；返回可回给 Mod 的 URL（None = 当前平台 / 环境做不到）。
pub(crate) fn open_native_session(port: u16) -> Option<String> {
    if port == 0 {
        return None;
    }
    #[cfg(windows)]
    {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        let program = pick_program(dir, |path| path.is_file())?;
        spawn_detached(&program, &session_args(port)).ok()?;
        Some(crate::host_layout::app_url(port))
    }
    #[cfg(not(windows))]
    {
        let _ = port;
        None
    }
}

/// detached spawn（不等待；stdio 全 null）。仅 Windows 编译。
#[cfg(windows)]
fn spawn_detached(program: &Path, args: &[String]) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    // DETACHED_PROCESS(0x8) | CREATE_NEW_PROCESS_GROUP(0x200)：
    // 宿主退出不连带关闭会话窗，也不把 Ctrl+C 传给子进程。
    const CREATE_FLAGS: u32 = 0x0000_0008 | 0x0000_0200;
    std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_FLAGS)
        .spawn()
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_order_prefers_launcher_then_desktop() {
        let dir = Path::new("C:/app");
        assert_eq!(program_candidates(), [LAUNCHER_EXE, DESKTOP_EXE]);
        let launcher = dir.join(LAUNCHER_EXE);
        let desktop = dir.join(DESKTOP_EXE);
        assert_eq!(
            pick_program(dir, |path| path == launcher || path == desktop),
            Some(launcher.clone())
        );
        assert_eq!(pick_program(dir, |path| path == desktop), Some(desktop));
        assert_eq!(pick_program(dir, |_| false), None);
    }

    #[test]
    fn session_args_match_flutter_launcher() {
        assert_eq!(
            session_args(18080),
            vec![
                "--session".to_string(),
                "--port".to_string(),
                "18080".to_string()
            ]
        );
        // 端口 0 = 未绑定：不拉起（否则会连到一个不存在的端口）。
        assert_eq!(open_native_session(0), None);
    }
}
