//! 协议 2 宿主运行时（S6，2026-11-29）。
//!
//! # 使命
//!
//! 让「进程型 Mod」不再只能靠编译期 trait 接进宿主：宿主拉起一个外置进程，
//! 注入一次性启动上下文（地址 + 令牌 + instance），进程经本模块的 HTTP 端点
//! 握手、上报就绪、调用能力；宿主经 WS 单向推事件 / 播放读数。协议形状是
//! crates/live2d-ai-mod-protocol（冻结），本模块只实现宿主侧传输与状态机。
//!
//! 设计真源：D:/live2dai/artifacts/s6-desk-pet/DESIGN-protocol-2-v1.md §1-§3。
//!
//! # 文件拆分（每个文件一件事，均 ≤500 行）
//!
//! - registry：实例表 / 令牌（401 与 403 分界）/ 握手状态机 / 状态 JSON；
//! - events：宿主前端 hub → 容量 256 事件环（续接 / 缺口判定）；
//! - http：/hello /ready /error /close /call（Bearer 鉴权 + Welcome 组装）；
//! - ws：/events 事件流（snapshot → replay/resync → playback 30Hz → heartbeat
//!   → shutdown）；
//! - caps：八个方法到既有宿主接缝的映射（如实失败，不假装成功）；
//! - session：app.open_session 的原生会话拉起（detached launcher）；
//! - wiring：cli_entry 的宿主能力装配（从 cli_entry 抽出以便单测）。
//!
//! # 与协议 1 的边界
//!
//! 协议 1（schema 1 / protocol=1 的基础进程包）**不经过**本模块：不注入环境
//! 变量、不建实例、不出现在 GET /api/v1/mods/runtime。那条路径逐字不变。

mod caps;
mod events;
mod http;
mod registry;
/// Windows 才有原生会话拉起路径；Linux 上这些纯函数只被单测使用，
/// 因此非 Windows 构建允许它们「看起来没被用到」（不是死代码）。
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) mod session;
mod state;
mod wiring;
mod ws;

#[cfg(test)]
pub(crate) use caps::Capabilities;
pub(crate) use http::{bearer_token, handle_http, handle_status, is_http_path};
pub(crate) use registry::RuntimeRegistry;
pub(crate) use wiring::install_web_capabilities;
pub(crate) use ws::{WS_PATH, handle_events_ws};
