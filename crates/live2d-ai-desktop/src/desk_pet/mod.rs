//! 0.4.3 桌宠 demo：只把皮套透出来（`--desk-pet`，仅 Windows）。
//!
//! 双击（无参数）与 `--web` 行为**一字不变**：听端口、开启动器、不开宠物窗。
//! 只有 `--desk-pet` 会 arm 本模块；`web_api::start_server` 在 **bind 成功且
//! 已打印「已监听」之后**调 start_if_armed，于是 HTTP 服务照常跑、旁边多一扇
//! 无边框置顶、只显示皮套的分层窗。
//!
//! # 0.4.3 之后这一版（桌宠窗增强）改了什么
//!
//! - **命中**（`hit`）：缺省 `opaque`——alpha ≥ 16 的像素吃鼠标，其余穿透到桌面；
//!   `through` 恢复 0.4.3 的整窗穿透，`window` 整矩形吃鼠标（调试用）。
//! - **拖动**：在命中的像素上按住左键可拖动窗，松手留下新位置（本进程内记住，不写盘）。
//! - **配置**：`hit` / `opacity` / `always_on_top` / `height_ratio`，解析在 `config.rs`
//!   （纯函数）；本文件只消费 `PetConfig`，缺省值即 0.4.3 的构图。配置来源是
//!   `mods.json` 的 `mods.desk-pet.config`（rc.2，见 `manifest.rs`）：读不到 / 坏值
//!   一律用合同缺省；命令行 `--desk-pet` 也读同一段。
//! - **DPI**：建窗前把进程设为 Per-Monitor V2，高分屏不再被系统放大糊掉（`window.rs`）。
//!
//! # 为什么本文件平台无关
//!
//! Win32 全在 `window.rs`（`#[cfg(windows)] mod window;`）与 `hit.rs` 的 Windows 段：
//! **非 Windows 不编译窗口模块**，也不链接 user32/gdi32。留在本文件的是可纯函数化的
//! 三件事——窗口几何 window_rect、预乘 fill_premultiplied_bgra、配置解析（`config`）
//! 与 alpha 采样判定（`hit`）——它们的单测在 Linux 上也真跑。
//!
//! # 失败语义（硬约束）
//!
//! 宠物窗是**旁路**：无桌面 / 无 GPU / 皮套包缺失 / Win32 调用失败，一律只
//! `tracing::error!(target: "desk_pet", …)`，**HTTP 服务继续、进程退出码不变**。
//! 窗口线程带 `catch_unwind` 兜底，且从不 unwrap 到服务线程上。
//!
//! 真机证据（Windows 2560×1600 / 150% / RTX 5060）：H1 基线与 H3 命中拖动、H4 DPI
//! 的截图与日志原文见 `D:\live2dai\plan\VERIFY-desk-pet-win.md`。

// 非 Windows：纯函数只被单测使用（窗口模块根本不编译）。
#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use l2d::renderer::RgbaFrame;

/// OBS 捕获：透明 / 绿幕 DIB 合成（纯函数，开窗时读取一次环境变量）。
mod capture;
/// 配置解析（纯函数，`hit` / `opacity` / `always_on_top` / `height_ratio`）。
mod config;
/// 命中与拖动（`hit = opaque` 时按 alpha 采样；纯采样部分 Linux 单测）。
mod hit;
/// 帧循环读的运行配置（置顶 / 透明度 / 命中 / 窗高）。
mod live;
/// rc.2：`mods.json` 的 `mods.desk-pet.config` 读取 + 开窗判定（纯函数 + 读文件边界）。
mod manifest;
/// 2026-11-17 纠正版：六组右键菜单的**状态与命令表**（平台无关，Linux 单测真跑）。
pub(crate) mod menu_state;
/// 2026-11-17「先进网页，再切桌宠」：窗的运行态、重复开关、HWND 与端口槽。
/// 抽成独立文件是为了 `mod.rs` / `window.rs` 都不越过 500 行。
mod runtime;
/// 切换皮肤：已安装模型列表、当前皮肤持久化、帧循环换模邮箱。
pub(crate) mod skin;
#[cfg(windows)]
pub use runtime::{clear_hwnd, set_hwnd};
#[allow(unused_imports)] // test target 下 mode::apply 走纯决策分支，不碰这些
pub use runtime::{close_pet, http_port, open_pet, set_http_port};

/// 2026-11-17 长期陪伴：事件桥 / 气泡 / 按住说话。纯判定与状态机平台无关，
/// Linux 单测同样真跑；Win32 绘制与 cpal 输入流只在 Windows 目标编译。
pub(crate) mod bridge;
pub(crate) mod bubble;
/// 气泡的 DPI 与双泡动态几何（平台无关，Linux 单测真跑）。
mod bubble_layout;
/// 简易会话框：独立 Win32 小窗、可拖边缩放、置顶与角色窗互不影响。
#[cfg(windows)]
mod chat;
/// 会话历史与工作区放置（平台无关；不使用气泡的短句省略）。
mod chat_history;
mod chat_layout;
/// 窗线程每帧编排（气泡 + 按住说话收在一处，`window.rs` 只多两行）。
#[cfg(windows)]
mod companion;
/// 六组右键菜单（子菜单 + 副作用）。逻辑不写进已满的 `window.rs`。
#[cfg(windows)]
mod menu;
/// 2026-11-17「先进网页，再切桌宠」：模式切换（路由与右键菜单共用）。
pub(crate) mod mode;
pub(crate) mod talk;

/// Win32 裸绑定（类型 / 常量 / 结构体 / extern；只在 Windows 目标编译）。
#[cfg(windows)]
mod win32;
/// Win32 窗口策略（窗口类、DIB、UpdateLayeredWindow、命中/拖动、帧循环；仅 Windows）。
#[cfg(windows)]
mod window;

/// 窗高比例的历史常量名（0.4.3 rc.2 的构图旋钮）。
///
/// 现在由配置键 `height_ratio` 覆盖（钳位在 0.25..=0.9，见 `config`）；本常量只是
/// 缺省值的别名，保留旧名是为了 `docs/versions/0.4.md` 的记述仍能对上号。
// 旧名只为对得上 `docs/versions/0.4.md` 的记述；生产路径按 `PetConfig` 走。
#[allow(dead_code)]
pub const WINDOW_SCREEN_HEIGHT_RATIO: f32 = config::HEIGHT_RATIO_DEFAULT;
/// bai 画布 4000×6000 ⇒ 宽:高 = 2:3（与 `aspect_fit_transform` 配合，像素不拉伸）。
pub const CANVAS_ASPECT_W_OVER_H: f32 = 2.0 / 3.0;
/// 右下角留边的最小值（像素）。
pub const MARGIN_MIN_PX: i32 = 24;
/// 缩进屏幕时的最小边下限（只为避免 0/负尺寸，不参与构图）。
const MIN_SIDE_PX: i32 = 16;

/// 进程级开关：只有生产 `--desk-pet` 启动路径会打开它（与 browser / restart
/// 同一纪律——测试与库调用不 arm，否则跑测试也会去开窗）。
static ARMED: AtomicBool = AtomicBool::new(false);

/// arm 时一并存下的配置快照；`start_if_armed` 取走后清空（一扇窗只开一次）。
static ARMED_CONFIG: Mutex<Option<config::PetConfig>> = Mutex::new(None);

/// 打开「监听成功后开宠物窗」，用合同缺省配置（**不是**生产入口）。
///
/// rc.2 起生产路径走 [`arm_from_startup`]：它先读 `mods.desk-pet.config`，再
/// `arm_with` 交进解析结果；本函数只保留给「用缺省构图」的调用与测试。
#[allow(dead_code)]
pub fn arm() {
    arm_with(config::PetConfig::default());
}

/// 带配置地 arm（同一进程只生效一次；后一次覆盖前一次的快照）。
pub fn arm_with(pet_config: config::PetConfig) {
    if let Ok(mut slot) = ARMED_CONFIG.lock() {
        *slot = Some(pet_config);
    }
    ARMED.store(true, Ordering::SeqCst);
}

/// 生产启动入口（rc.2）：决定要不要开窗，并读 `mods.desk-pet.config` 当配置。
///
/// 判定见 [`manifest::should_open`]：命令行 `--desk-pet` 优先；否则要求本进程
/// 工厂表里有 `desk-pet` 且 manifest `enabled` 为真。缺省二进制工厂数是 0，
/// 所以双击 / `--web` 的行为不变（只有命令行能开窗）。
///
/// 返回是否 arm（单测可断言；不创建 HWND、不起线程）。
pub fn arm_from_startup(cli_requested: bool) -> bool {
    let path = crate::web_api::cli_entry::mods_path_for_web();
    let manifest = manifest::read_manifest(&path);
    arm_from_manifest(cli_requested, &manifest)
}

/// [`arm_from_startup`] 的纯逻辑部分：判定 → 解析配置 → arm（manifest 由调用方给）。
pub fn arm_from_manifest(cli_requested: bool, manifest: &serde_json::Value) -> bool {
    let factory_ids: Vec<&str> = crate::AVAILABLE_MOD_FACTORIES
        .iter()
        .map(|factory| factory.descriptor().id)
        .collect();
    if !manifest::should_open(cli_requested, &factory_ids, manifest) {
        return false;
    }
    arm_with(manifest::config_from_manifest(manifest));
    true
}

/// 进程级测试互斥：本模块与 `menu_state` 的单测都读写**进程内的全局态**
/// （`ARMED` / `ARMED_CONFIG` / `menu_state::STATE`），而 `cargo test` 默认在
/// 同一个二进制里**多线程并行**跑测试。不加锁时两条测试会互相踩：一边的
/// `reset` 把另一边刚拨好的状态抹掉，表现为「单跑必过、全量偶发失败」
/// （实测 `arm_from_manifest_follows_cli_and_reads_config` 在
/// `armed_for_test()` 上读到另一条测试留下的 `Some(PetConfig)`）。
///
/// M1R3：这把锁升级为**整个 crate 的全局态测试锁**
///（`crate::test_globals`）——`bridge::HOST`（install_host 可替换）、
/// `own_config_writer::GLOBAL_WRITER`、本模块的 ARMED 都属于同一类
/// 进程级单例，任何一把模块私锁都罩不住跨模块的并行组合。
/// 只在测试目标存在，生产的 `arm` / `start_if_armed` 语义一字未改。
///
/// 取那把锁；调用方必须把返回值绑到一个活到测试结束的变量上
///（`let _guard = test_guard();`），否则锁在语句末尾就放掉了。
///
/// 一条测试 panic 后锁会中毒：取回内值继续，避免**一次失败连坐后面所有测试**。
#[cfg(test)]
pub(crate) fn test_guard() -> std::sync::MutexGuard<'static, ()> {
    crate::test_globals::lock()
}

#[cfg(test)]
fn reset_armed_for_test() {
    ARMED.store(false, Ordering::SeqCst);
    if let Ok(mut slot) = ARMED_CONFIG.lock() {
        *slot = None;
    }
}

#[cfg(test)]
fn armed_for_test() -> Option<config::PetConfig> {
    ARMED_CONFIG.lock().ok().and_then(|slot| *slot)
}

/// 监听成功后开宠物窗；未 arm → 什么都不做。
///
/// 用 `swap(false)` 而不是 `load`：一扇窗只开一次（自重启的替身是**另一个
/// 进程**，本进程不该被重复调用开出第二扇窗）。
///
/// 线程名固定 `desk-pet`，线程体用 `catch_unwind` 包住：宠物窗失败（含
/// panic）只留一条 error 日志，**不碰 HTTP 线程、不改退出码**。
///
/// 非 Windows：`--desk-pet` 在解析期就被拒（退出码 2），这里没有任何窗口可开
/// ——只读一次 ARMED，让两侧共用同一份 arm 语义。
pub fn start_if_armed() {
    if !ARMED.swap(false, Ordering::SeqCst) {
        return;
    }
    let pet_config = ARMED_CONFIG
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
        .unwrap_or_default();
    if let Err(e) = runtime::spawn_pet_thread(pet_config) {
        tracing::error!(target: "desk_pet", "宠物窗未打开：{e}（HTTP 服务继续）");
    }
}

/// 窗口矩形 `(x, y, width, height)`（屏幕像素，左上角原点）。
///
/// 策略：窗高 = 屏高 × `height_ratio`（缺省 0.75，配置键钳在 0.25..=0.9）；
/// 宽 = 高 × 2/3（CANVAS_ASPECT_W_OVER_H，bai 画布 4000×6000）；贴**右下角**，
/// 留边 `max(24, 屏高/40)`；屏幕太小时整体等比缩到可用区域，**不越界、不出现
/// 负坐标或 0 尺寸**。
///
/// 纯函数（不读真实屏幕）：Windows 上由 `window::run_once` 用
/// `GetSystemMetrics(SM_CXSCREEN/SM_CYSCREEN)` 的结果与配置里的比例喂进来。
pub fn window_rect(screen_w: i32, screen_h: i32, height_ratio: f32) -> (i32, i32, i32, i32) {
    let sw = screen_w.max(1);
    let sh = screen_h.max(1);
    let margin = (sh / 40).max(MARGIN_MIN_PX);
    // 比例再做一次防御性钳位（配置层已钳过；window_rect 是 pub，别让调用方
    // 传 NaN / 0 把窗缩没了）。
    let ratio = if height_ratio.is_finite() {
        height_ratio.clamp(config::HEIGHT_RATIO_MIN, config::HEIGHT_RATIO_MAX)
    } else {
        config::HEIGHT_RATIO_DEFAULT
    };
    // 目标尺寸：屏高 × 比例，宽按画布 2:3。
    let mut height = (sh as f32 * ratio).round() as i32;
    let mut width = (height as f32 * CANVAS_ASPECT_W_OVER_H).round() as i32;
    // 缩到「屏幕减两侧留边」以内（小屏/异常值也不越界），比例优先保宽。
    let max_w = (sw - 2 * margin).max(MIN_SIDE_PX);
    let max_h = (sh - 2 * margin).max(MIN_SIDE_PX);
    if width > max_w {
        let scale = max_w as f32 / width as f32;
        width = max_w;
        height = (height as f32 * scale).round() as i32;
    }
    if height > max_h {
        let scale = max_h as f32 / height as f32;
        height = max_h;
        width = (width as f32 * scale).round() as i32;
    }
    let width = width.max(1);
    let height = height.max(1);
    let x = (sw - width - margin).max(0);
    let y = (sh - height - margin).max(0);
    (x, y, width, height)
}

/// 直通 alpha 的 RGBA 帧 → **预乘 BGRA**（Windows 分层窗 AC_SRC_ALPHA 要求）。
///
/// - 目标 DIB 是 32bpp、**B 在最低字节**，所以这里换位：`out = [B*A, G*A, R*A, A]`；
/// - 预乘用 round-to-nearest `(c * a + 127) / 255`：a=255 时原值不变、a=0 时
///   三个分量全 0（半透明边缘不发灰）；
/// - out 必须与 `frame.pixels` 等长（`w*h*4`）：不等是编程错误，直接 assert
///   ——它发生在宠物窗线程内，被 start_if_armed 的 catch_unwind 收住，不会碰到
///   HTTP 线程。
pub fn fill_premultiplied_bgra(frame: &RgbaFrame, out: &mut [u8]) {
    assert_eq!(
        out.len(),
        frame.pixels.len(),
        "预乘目标长度必须等于 RGBA 字节数"
    );
    for (src, dst) in frame
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        let alpha = u32::from(src[3]);
        let premultiply = |channel: u8| -> u8 { ((u32::from(channel) * alpha + 127) / 255) as u8 };
        dst[0] = premultiply(src[2]); // B
        dst[1] = premultiply(src[1]); // G
        dst[2] = premultiply(src[0]); // R
        dst[3] = src[3]; // A
    }
}

/// `hit = window`（调试）专用：把整帧 alpha 的下限抬到 1。
///
/// Windows 分层窗（`UpdateLayeredWindow` + `ULW_ALPHA`）里 **alpha=0 的像素由系统
/// 判为穿透**——`WM_NCHITTEST` 根本收不到这些点，光改 `hit.rs` 的 verdict 不足以
/// 「整矩形吃鼠标」。抬到 1（预乘后颜色 ≤1，肉眼不可见）即可让系统按「非零 alpha」
/// 把整矩形交给本窗。`opaque` / `through` 不走这里，像素零改动。
pub fn raise_alpha_floor_for_window_mode(frame: &mut RgbaFrame) {
    for pixel in frame.pixels.as_chunks_mut::<4>().0 {
        pixel[3] = pixel[3].max(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1080p 缺省比例：窗 540×810，右下留边 27（= max(24, 1080/40)）。
    #[test]
    fn window_rect_is_three_quarters_height_twothirds_width_at_bottom_right() {
        assert_eq!(
            window_rect(1920, 1080, WINDOW_SCREEN_HEIGHT_RATIO),
            (1353, 243, 540, 810)
        );
        // 4K：1620 = 2160*3/4；宽 1080 = 1620*2/3；留边 54。
        assert_eq!(
            window_rect(3840, 2160, WINDOW_SCREEN_HEIGHT_RATIO),
            (2706, 486, 1080, 1620)
        );
    }

    /// 配置里的 height_ratio 直接改窗高；宽仍按 2:3 跟。
    #[test]
    fn window_rect_follows_configured_height_ratio() {
        // 1080 屏：0.4 ⇒ 高 432、宽 288；留边 27。
        assert_eq!(window_rect(1920, 1080, 0.4), (1605, 621, 288, 432));
        // 0.9 ⇒ 高 972、宽 648。
        assert_eq!(window_rect(1920, 1080, 0.9), (1245, 81, 648, 972));
        // 越界/NaN 走防御性钳位（配置层已钳过，这里钉住 window_rect 自身）。
        assert_eq!(window_rect(1920, 1080, 5.0), window_rect(1920, 1080, 0.9));
        assert_eq!(
            window_rect(1920, 1080, f32::NAN),
            window_rect(1920, 1080, WINDOW_SCREEN_HEIGHT_RATIO)
        );
    }

    /// 小屏不能越界：尺寸缩进可用区域，坐标不为负，且整扇窗仍在屏幕内。
    #[test]
    fn window_rect_never_goes_negative_or_off_screen() {
        for (sw, sh) in [(800, 600), (320, 240), (100, 100), (1, 1), (0, 0)] {
            let (x, y, w, h) = window_rect(sw, sh, WINDOW_SCREEN_HEIGHT_RATIO);
            assert!(w >= 1 && h >= 1, "尺寸必须为正: {sw}x{sh} → {w}x{h}");
            assert!(x >= 0 && y >= 0, "坐标必须非负: {sw}x{sh} → ({x},{y})");
            assert!(
                x + w <= sw.max(1) && y + h <= sh.max(1),
                "整扇窗必须留在屏幕内: {sw}x{sh} → ({x},{y},{w},{h})"
            );
        }
    }

    /// 预乘：A=0 全 0、A=255 原值换位、A=128 逐通道 round-to-nearest，B 在最低字节。
    #[test]
    fn premultiply_is_bgra_round_to_nearest() {
        let frame = RgbaFrame {
            width: 3,
            height: 1,
            pixels: vec![
                255, 0, 0, 128, // R=255,A=128 → B/G=0, R=(255*128+127)/255=128
                10, 20, 30, 0, // 全透明 → 三个分量全 0
                10, 20, 30, 255, // 不透明 → BGRA 换位
            ],
        };
        let mut out = vec![0_u8; frame.pixels.len()];
        fill_premultiplied_bgra(&frame, &mut out);
        assert_eq!(&out[0..4], &[0, 0, 128, 128]);
        assert_eq!(&out[4..8], &[0, 0, 0, 0]);
        assert_eq!(&out[8..12], &[30, 20, 10, 255]);
    }

    /// 半透明的小值也要 round（(1*128+127)/255 = 1），不是截断成 0。
    #[test]
    fn premultiply_rounds_instead_of_truncating() {
        let frame = RgbaFrame {
            width: 1,
            height: 1,
            pixels: vec![1, 1, 1, 128],
        };
        let mut out = vec![0_u8; 4];
        fill_premultiplied_bgra(&frame, &mut out);
        assert_eq!(out, vec![1, 1, 1, 128]);
    }

    /// `window` 调试模式：只把 alpha=0 抬到 1，已有 alpha 与 RGB 一个字节都不动。
    #[test]
    fn window_mode_alpha_floor_only_raises_zero_alpha() {
        let mut frame = RgbaFrame {
            width: 2,
            height: 1,
            pixels: vec![10, 20, 30, 0, 10, 20, 30, 200],
        };
        raise_alpha_floor_for_window_mode(&mut frame);
        assert_eq!(&frame.pixels[0..4], &[10, 20, 30, 1]);
        assert_eq!(&frame.pixels[4..8], &[10, 20, 30, 200]);
    }

    #[test]
    #[should_panic(expected = "预乘目标长度")]
    fn premultiply_rejects_wrong_length() {
        let frame = RgbaFrame {
            width: 1,
            height: 1,
            pixels: vec![1, 2, 3, 4],
        };
        let mut out = vec![0_u8; 3];
        fill_premultiplied_bgra(&frame, &mut out);
    }

    /// 非 Windows：arm + start_if_armed 立即返回，不起线程、不 panic
    /// （解析期已拒绝 `--desk-pet`，这条钉住「不启动任何东西」）。
    #[cfg(not(windows))]
    #[test]
    fn start_if_armed_is_a_noop_off_windows() {
        // arm 会写进程级 ARMED / ARMED_CONFIG：与 arm_from_manifest_* 那条共用
        // 一把测试锁，否则「这边刚 arm、那边刚 reset」会互相抹掉。
        let _guard = crate::desk_pet::test_guard();
        reset_armed_for_test();
        arm_with(config::PetConfig::default());
        start_if_armed();
        start_if_armed(); // swap 语义：第二次无需再做事
        reset_armed_for_test();
    }

    /// rc.2：开窗判定与配置来源（工厂 0 + 命令行 → 开；配置取自 manifest；
    /// 工厂 0 时 manifest enabled 不参与）。不创建 HWND、不起线程。
    #[test]
    fn arm_from_manifest_follows_cli_and_reads_config() {
        // 单测之间不并发：本测试反复 reset / arm 进程级 ARMED_CONFIG，与
        // `start_if_armed_is_a_noop_off_windows` 并行时会互相踩（见 test_guard）。
        let _guard = crate::desk_pet::test_guard();
        reset_armed_for_test();
        let manifest = serde_json::json!({
            "mods": {"desk-pet": {
                "enabled": false,
                "config": {"hit": "through", "height_ratio": 0.4}
            }}
        });
        // 工厂 0 且无命令行 → 不开窗（双击 / --web 行为不变）。
        assert!(!arm_from_manifest(false, &manifest));
        assert_eq!(armed_for_test(), None);
        // 命令行优先于 enabled: false，且配置来自 manifest（不是合同缺省）。
        assert!(arm_from_manifest(true, &manifest));
        let armed = armed_for_test().expect("命令行应 arm");
        assert_eq!(armed.hit, config::HitMode::Through);
        assert_eq!(armed.height_ratio, 0.4);
        // 坏 manifest：命令行仍能开窗，但用合同缺省。
        reset_armed_for_test();
        assert!(arm_from_manifest(
            true,
            &serde_json::json!({"mods": {"desk-pet": {"config": "坏值"}}})
        ));
        assert_eq!(armed_for_test(), Some(config::PetConfig::default()));
        // 工厂为 0 时 manifest enabled 不参与判定。
        reset_armed_for_test();
        assert!(!arm_from_manifest(
            false,
            &serde_json::json!({"mods": {"desk-pet": {"enabled": true}}})
        ));
        assert_eq!(armed_for_test(), None);
        reset_armed_for_test();
    }
}
