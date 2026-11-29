//! Web API 入口（节点 D2 接线，2026-08-28）。
//!
//! 责任：
//! - [`start_server`]：在 `127.0.0.1:<port>` 起 tiny_http，循环 accept；
//! - [`route`]：根据 method+path 派发到具体 handler（**纯函数**，便于单测）；
//! - [`ServerContext`]：跨 handler 共享 [`StatusContext`]、config 路径、
//!   可选 [`SupervisorHandle`] 与 [`ws::Broadcaster`]。
//!
//! 安全（P0 红线）：
//! - 监听仅 loopback（`127.0.0.1`，**不**绑 `0.0.0.0` / `::`）；
//! - **不**回 `Access-Control-Allow-Origin`（默认拒绝跨域）；
//! - GET 响应走脱敏视图，**不**含密钥；
//! - handler 内不调用 `Command::new`（P0-4 审计由 `forbidden_paths.rs` 保证）。
//! - **D-P0B 2026-08-29**：WS 升级前做 `Origin` 同源校验；HTTP mutating
//!   端点 dispatch 前做 `Origin` + `Content-Type` 校验。详见 [`security`] 模块。
//!
//! 路径派发表（method + path → 路由 ID）：
//! - `GET /` 或 `GET /index.html` → **启动器页（200）**（0.3.11；见
//!   [`launcher`]）。`GET /launcher/*.woff2` → 同源自托管字体。
//!   原生 JS 前端已于 2026-09-11 删除；`/app/` 才是 Flutter）
//! - `GET /app*` → Flutter Web 产物（`shell/flutter/build/web/`）
//! - `GET /api/v1/app/capabilities` → `app.capabilities`
//! - `GET /api/v1/app/status` → `app.status`
//! - `GET /api/v1/settings` → `settings.get`
//! - `PATCH /api/v1/settings` → `settings.patch`
//! - `GET /api/v1/env` → `env`（键名 + 是否已设置；**不回显值**）
//! - `PUT /api/v1/env` → `env`（写 `.env` 单键 + 热重载）
//! - `POST /api/v1/settings/test/llm` → `settings.test_llm`
//! - `POST /api/v1/settings/test/tts` → `settings.test_tts`
//! - `POST /api/v1/chat` → `chat.post`（W2：HTTP 对话入口）
//! - `POST /api/v1/chat/stop` → `chat.stop`（W2：停止当前轮）
//! - `POST /api/v1/voice/transcript` → 前置静态路由（**未挂载存根**：实现已随
//!   `voice-input` Mod 移出主仓；未挂载时 404 `mod_disabled`，见 [`voice_routes`]）
//! - `GET /.well-known/agent-card.json` / `POST /api/v1/a2a` → A2A 前置路由
//!   （**未挂载存根**：两条路径都 404 `mod_disabled`，协议核已移出主仓，
//!   见 [`a2a_gate`]）
//! - `GET /api/v1/logs`（dev_mode=true） → `logs.get`
//! - `GET /api/v1/logs/levels`（dev_mode=true） → `logs.levels`
//! - `GET / POST / PATCH / DELETE /api/v1/models*` → `models`（D3 落地，2026-08-28）
//! - `GET /ws/runtime` / `GET /ws/state` → WS 升级（独立处理，不经 dispatch）
//! - `GET /api/v1/mod-runtime/events` → 协议 2 事件流 WS 升级（S6，Bearer 令牌）
//! - `POST /api/v1/mod-runtime/{hello,ready,error,close,call}` → 协议 2 端点
//!   （S6，Bearer 令牌；前置于 dispatch，见 [`mod_runtime`]）
//! - `GET /api/v1/mods/runtime` → 协议 2 实例只读状态（S6，见 mod_runtime）
//! - 其它（scripts）→ `not_implemented`（501；D4 填）
//!
//! 2026-09-11 用户裁决：「LLM 不暴露任何工具，只做对话」+「从前后端抹去相关
//! 字段不做实现」——D4 的动作命令端点（`GET /api/v1/commands` 与
//! `POST /api/v1/commands/{id}/invoke`）及其注册表已整体删除，
//! `RouteId::Commands` 不再存在；`/api/v1/commands*` 现在落回
//! `RouteId::NotImplemented`（501），与其它未实现前缀一致。

use std::io::Cursor;
use std::sync::Arc;

use tiny_http::{Method, Request, Response, Server};

use live2d_ai_runtime::AppSettings;

use crate::supervisor::SupervisorHandle;
use crate::web_api::app_routes::{CapabilitiesContext, StatusContext};

/// A2A（Agent2Agent）**未挂载存根**（2026-10-19）：`GET /.well-known/agent-card.json`
/// 与 `POST /api/v1/a2a` 都回 404 `mod_disabled`；`is_a2a_path` 仍做前置判断。
/// 协议核（card / JSON-RPC / 任务表）与宿主门的历史实现已随 `a2a` Mod 移出主仓。
pub mod a2a_gate;
/// Web API 子模块。
pub mod app_routes;
pub mod chat_draft;
#[cfg(test)]
mod chat_draft_tests;
pub mod chat_routes;
pub mod cli_entry;
/// M2 Step2：桌面渲染帧流（/ws/render）。
pub(crate) mod desktop_preset;
/// HTTP 派发（method+path → RouteId → handler；D-P0B 安全校验 + D-P0C
/// 动态装配 supervisor）。拆分承载：保持 `mod.rs` ≤ 500。
pub mod dispatch;
pub mod dto;
/// 密钥真源端点（rc.2 2026-09-12）：`GET /api/v1/env` +
/// `PUT /api/v1/env`。**永不回显密钥值**，写盘走 `.env` + 热重载。
pub mod env_routes;
/// `env_routes` 的单元测试（自 `env_routes.rs` 拆出：>500 行棘轮，2026-10-16）。
#[cfg(test)]
mod env_routes_tests;
/// 外部注入 FIFO 队列（0.3.14）：打包树（`feature = "packed-mods"`）里由
/// `packed_mods::external` 的 handler `push`、`packed_mods::pump` 线程 `pump`；
/// 缺省树仍是 404 存根、队列没有调用方（见 [`external_queue`] 头注）。
pub mod external_queue;
/// 外部文本注入端点（**未挂载存根**，2026-10-19）：`POST /api/v1/external/chat`
/// 未挂载时 404 `mod_disabled`（实现随 `external-input` Mod 移出主仓）。
/// 静态前置路由（见 `run_request_loop` E5-T3 判定点）。
pub mod external_routes;
/// Flutter Web 前端托管（`/app` 与 `/app/*`；2026-09-10 点火轮）。
pub mod flutter_app;
/// 外挂资料读盘（2026-11-16 热槽记忆 M5）：只在「查」时读，说话路径不碰磁盘。
pub mod hot_material;
#[cfg(test)]
mod hot_material_tests;
/// 启动器页（0.3.11）：`GET /` / `GET /index.html` 的这一页 + 同源字体。
/// 页面逻辑全在 `assets/launcher.html` 的内联 CSS/JS 里，不新增 API 路由。
pub mod launcher;
pub mod log_routes;
/// 0.4.6：三条前置路由的编译期分派——缺省树 = 未挂载存根（404），打包树
/// （`feature = "packed-mods"`）= `packed_mods` 的真实宿主接线。
pub mod mod_front_routes;
/// **唯一模型根**（rc.2，2026-09-12）：静态 `/models/*` 与模型库 registry /
/// import 共用的那一个根。两个根会导致「激活了但没换皮」，见模块头注。
pub(crate) mod model_root;
/// 模型资产路由（D3，2026-08-28）：`/api/v1/models*` 端点 + registry
/// + 路径安全 + 原子写回。子模块化（`models_routes::handlers` 等），
/// 本文件仅声明入口。
pub mod models_routes;
/// Mod 管理 HTTP API（节点 E5 补充，2026-08-30）：
/// `GET /api/v1/mods` 与 `POST /api/v1/mods/{id}/{action}`。
pub mod mods_routes;
/// 0.4.6：**打包临时树专用**的宿主接线（七 Mod 静态链进 binary 时才编译）。
/// 缺省提交不引用任何 Mod 实现，见 [`mod_front_routes`] 与 Cargo.toml 的
/// `packed-mods` 特性说明。
#[cfg(feature = "packed-mods")]
pub mod packed_mods;
/// 浏览器播放忙上报（0.3.14）：`POST /api/v1/playback`。状态 = [`ServerContext`]
/// 上的 [`playback_gate::PlaybackGate`]；缺省闲，超时视为闲（不丢队列）。
pub mod playback_gate;
/// /render 页面与 wasm-bindgen 产物文件名解析（0.4.7 rc.5：js 与 wasm 各自 hash）。
pub mod render_page;
pub mod render_stream;
/// 通用 JSON 错误响应 helper（D-P0B 拆分承载，2026-08-29）。
pub(crate) mod responses;
/// 设置保存「必须重启」时的**自重启**落点（2026-10-09）：
/// 起一个同 argv 的替身 + 退出本进程，**只重启 18080 上这一个服务**。
pub mod restart;
/// 本地 Web 安全边界（D-P0B，2026-08-29）。
pub mod security;
pub mod settings_routes;
/// Supervisor 运行时槽位（D-P0C 拆分承载）。
pub mod supervisor_slot;
/// `start_server` 实际端口解析（M1R，desk-pet 拆分）。
#[cfg(test)]
mod tests_bound_port;
#[cfg(test)]
mod tests_dev_mode;
/// `web_host_channels` 晚绑定回归（M1R，desk-pet 拆分）。
#[cfg(test)]
mod tests_host_channels;
#[cfg(test)]
mod tests_mod;
/// D-P0C（2026-08-29）首次配置闭环：动态装配 supervisor + apply_status。
#[cfg(test)]
mod tests_p0c;
#[cfg(test)]
mod tests_reload;
#[cfg(test)]
#[path = "tests_reload_m1r4r.rs"]
mod tests_reload_m1r4r;
/// 安全边界单元测试（D-P0B，2026-08-29）。
#[cfg(test)]
mod tests_security;
/// 安全边界 dispatch 端到端测试（D-P0B，2026-08-29）。
#[cfg(test)]
mod tests_security_e2e;
#[cfg(test)]
mod tests_ws;
/// WS ack / 事件投影 + broadcaster 槽位簿记（tests_ws 拆分，2026-10-17）。
#[cfg(test)]
mod tests_ws_acks;
/// WS 测试端握手/帧读取辅助（缓冲客户端）+ 「101 与首帧同批」确定性回归。
/// 单独承载：`tests_ws.rs` 已贴测试文件行数上限，修复不再让它增长。
#[cfg(test)]
mod tests_ws_client;
/// 语音**识别**端点（2026-11-16）：`POST /api/v1/voice/asr` → DeepSeek
/// `/v1/tools/asr` 的一次转发（核心链路，不是 Mod）。
///
/// 这是**二进制正文**端点，因而在 `run_request_loop` 里**先于** `read_body_from_request`
/// 接手（那条通道是 1 MiB + UTF-8 字符串）。
pub mod voice_asr;
/// 语音转写注入端点（**未挂载存根 → 2026-11-16 起明确退休**）：
/// `POST /api/v1/voice/transcript` 回 410 `voice_retired`，指向 `/api/v1/voice/asr`。
/// 静态前置路由（与 [`external_routes`] 同款）。
pub mod voice_routes;
/// Web 静态资产：/models/* 模型资产 + /render* WASM 渲染页（节点 E E2）。
pub mod wasm_assets;
/// WebSocket 桥（W2 任务，2026-08-29）。
pub mod ws;

/// 配置文件热重载文件监听器（2026-08-31）。
pub mod config_watch;
pub mod file_watcher;

/// 通用前端宿主能力的宿主侧装配（desk-pet 拆分 M1，2026-11-21）。
/// 契约类型在 mod-system；这里只做实现拼装，`cli_entry` 注入 HostChannels。
pub(crate) mod mod_capabilities;
/// S6（2026-11-29）：进程型 Mod 能力协议的宿主运行时（实例注册表 /
/// /api/v1/mod-runtime/* HTTP 端点 / 事件流 WS / GET /api/v1/mods/runtime）。
pub(crate) mod mod_runtime;

// S6（2026-11-25）：`POST /api/v1/desk-pet/mode` 这条**专用路由**已删除。
//
// 它是「核心为单个 Mod 开专用口子」的典型：路径里写死 `desk-pet`，handler 直
// 接调 `crate::desk_pet::mode::apply`。现在「网页 ↔ 桌宠」切换走通用通道
// `POST /api/v1/mods/desk-pet`（`action=command`、`command=mode`），
// 与其它 Mod 的动作走同一条路——核心不再认识任何一个具体 Mod 的名字。

/// 路由 ID（method+path 解析结果）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteId {
    /// `GET /api/v1/app/capabilities`
    AppCapabilities,
    /// `GET /api/v1/app/status`
    AppStatus,
    /// `GET /api/v1/settings`
    SettingsGet,
    /// `PATCH /api/v1/settings`
    SettingsPatch,
    /// `POST /api/v1/settings/test/llm`
    SettingsTestLlm,
    /// `POST /api/v1/settings/test/tts`
    SettingsTestTts,
    /// `POST /api/v1/chat`（W2 任务）
    ChatPost,
    /// `POST /api/v1/chat/stop`（W2 任务）
    ChatStop,

    /// `POST /api/v1/playback`（0.3.14：浏览器播放忙上报；body `{"busy":bool}`）。
    /// 只映射 POST；其它 method 不命中，按既有口径落 `NotImplemented`。
    Playback,
    /// `GET /api/v1/logs`（dev_mode 门控；W3 任务）。
    LogsGet,
    /// `GET /api/v1/logs/levels`（dev_mode 门控；W3 任务）。
    LogsLevels,
    /// `GET /api/v1/models`、`GET /api/v1/models/{id}`、`POST
    /// /api/v1/models/import`、`POST /api/v1/models/{id}/activate`、
    /// `PATCH /api/v1/models/{id}/display`、`DELETE /api/v1/models/{id}`
    /// —— 全部统一到 `Models`，由 `models_routes::dispatch` 内部按子路由
    /// 派发（D3 2026-08-28）。
    Models,
    /// `GET /api/v1/env`（读键名 + 是否已设置，**永不回显值**）与
    /// `PUT /api/v1/env`（写 `.env` 的单个键 + 热重载；rc.2 2026-09-12）。
    Env,
    /// 已冻结但本批未实现（D3/D5 填充）。
    NotImplemented,
    /// 路径完全未匹配。
    NotFound,
}

impl RouteId {
    /// 路由稳定 ID 字符串（用于错误体 `endpoint` 字段与日志）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AppCapabilities => "app.capabilities",
            Self::AppStatus => "app.status",
            Self::SettingsGet => "settings.get",
            Self::SettingsPatch => "settings.patch",
            Self::SettingsTestLlm => "settings.test_llm",
            Self::SettingsTestTts => "settings.test_tts",
            Self::ChatPost => "chat.post",
            Self::ChatStop => "chat.stop",
            Self::Playback => "playback",
            Self::LogsGet => "logs.get",
            Self::LogsLevels => "logs.levels",
            Self::Models => "models",
            Self::Env => "env",
            Self::NotImplemented => "not_implemented",
            Self::NotFound => "not_found",
        }
    }
}

/// 剥掉 URL 的查询串（`tiny_http` 的 `request.url()` **带** `?...`）。
///
/// # 为什么必须有（2026-09-11 修）
///
/// 全仓库的路由（[`match_route`]）都是**精确路径匹配**，而 `request.url()`
/// 把查询串也带进来了 —— 于是 `GET /api/v1/logs?limit=200` 匹配不上
/// `/api/v1/logs`，一路掉到 `NotImplemented`（**501**）。
/// Flutter 前端恰好就是这么调的（诊断面板取日志），所以那个面板在成品里
/// **从来没成功过**：它拿到的不是日志，是一个 501。
///
/// 路径匹配**不该**看见查询串——这是 HTTP 的常识，不是特例。
/// 所以剥在**请求循环的入口**（一处），而不是每遇到一个带参端点就补一次。
///
/// 目前没有任何端点读查询参数（要限流/过滤都在服务端内置常量里），
/// 所以剥掉不会丢信息；哪天要支持查询参数，应该在 `dispatch` 里显式传
/// 解析好的 `query`，而不是让路径匹配去猜。
pub fn strip_query(url: &str) -> &str {
    url.split('?').next().unwrap_or(url)
}

/// 路径匹配（**纯函数**，便于单测）。
///
/// 不读 body、不查 method 是否允许——method 校验在外层做。
///
/// WS 端点（`/ws/runtime`、`/ws/state`）由 `start_server` 单独走升级路径，
/// **不**出现在 `match_route` 结果里（避免被 `dispatch` 误派发）。
pub fn match_route(method: &Method, path: &str) -> RouteId {
    if path == "/api/v1/app/capabilities" && *method == Method::Get {
        RouteId::AppCapabilities
    } else if path == "/api/v1/app/status" && *method == Method::Get {
        RouteId::AppStatus
    } else if path == "/api/v1/settings" {
        if *method == Method::Get {
            RouteId::SettingsGet
        } else if *method == Method::Patch {
            RouteId::SettingsPatch
        } else {
            RouteId::NotFound
        }
    } else if path == "/api/v1/settings/test/llm" && *method == Method::Post {
        RouteId::SettingsTestLlm
    } else if path == "/api/v1/settings/test/tts" && *method == Method::Post {
        RouteId::SettingsTestTts
    } else if path == "/api/v1/chat" {
        // method 校验放在 handler 内：ChatPost 总会路由到 handle_chat，
        // 由 handler 自己判 method 返 405。这样 `GET /api/v1/chat` 不会
        // 落到 NotImplemented 误报"未实现"。
        RouteId::ChatPost
    } else if path == "/api/v1/chat/stop" {
        RouteId::ChatStop
    } else if path == "/api/v1/playback" && *method == Method::Post {
        // 0.3.14：浏览器播放忙上报。**只映射 POST**——其它 method 不命中，
        // 按既有口径落回 `NotImplemented`（与 `settings/test/*` 等 POST-only
        // 端点同款；不在路由表里单独写 405）。
        RouteId::Playback
    } else if path == "/api/v1/logs" && *method == Method::Get {
        RouteId::LogsGet
    } else if path == "/api/v1/logs/levels" && *method == Method::Get {
        RouteId::LogsLevels
    } else if path == "/api/v1/models"
        || path == "/api/v1/models/import"
        || (path.starts_with("/api/v1/models/") && is_models_subpath(path))
    {
        // D3（2026-08-28）：`/api/v1/models*` 系列统一到 `RouteId::Models`，
        // 由 `models_routes::dispatch` 内部按子路由细分（List/Import/Get/
        // Delete/Activate/Display）。`is_models_subpath` 校验路径形态合法
        // （避免任意字符串被接受为 id）。
        RouteId::Models
    } else if path == "/api/v1/env" {
        // GET = 读键名与「是否已设置」；PUT = 写 `.env`。
        // 其它 method 落到 handler 内返 405（与 chat 同款处理）。
        RouteId::Env
    } else if path.starts_with("/api/v1/") {
        // 已冻结但本批未实现（D3/D5）。
        RouteId::NotImplemented
    } else {
        RouteId::NotFound
    }
}

/// 路径形态合法性校验（仅用于路由表匹配；handler 内再走 `match_model_route`）。
///
/// 合法形态：
/// - `/api/v1/models/{id}` — id 不含 `/`、不含 `..`、不含 `\\`；
/// - `/api/v1/models/{id}/activate` — 仅 POST 允许（method 在 handler 内判）；
/// - `/api/v1/models/{id}/display` — 仅 PATCH 允许（method 在 handler 内判）。
fn is_models_subpath(path: &str) -> bool {
    let rest = path.strip_prefix("/api/v1/models/").unwrap_or("");
    if rest.is_empty() {
        return false;
    }
    let mut parts = rest.split('/');
    let id = parts.next().unwrap_or("");
    if id.is_empty() || id.contains("..") || id.contains('\\') {
        return false;
    }
    match parts.next() {
        None => true,
        Some("activate") => parts.next().is_none(),
        Some("display") => parts.next().is_none(),
        _ => false,
    }
}

/// 跨 handler 共享上下文。
#[derive(Clone)]
pub struct ServerContext {
    /// settings 视图与写盘路径。
    pub status_ctx: Arc<StatusContext>,
    /// capabilities 上下文（保留 hooks：D2 引入 uptime / 启动时戳会启用）。
    #[allow(dead_code)]
    pub capabilities_ctx: Arc<CapabilitiesContext>,
    /// **可更新的运行时 supervisor 槽位**（D-P0C 2026-08-29）。
    ///
    /// - 类型：`Arc<RwLock<Option<Arc<SupervisorHandle>>>>`；
    /// - **None** 槽位 ≠ 进程无能力：表示「当前未持有 supervisor 句柄」
    ///   （首次启动无配置 / 用户尚未填表 / 配置不完整无法创建）；
    /// - **Some(arc)** 槽位表示「supervisor 已就绪」——
    ///   `POST /api/v1/chat` 走 arc，`PATCH` 写盘后走 `arc.reload()`。
    ///
    /// 槽位 API 见 [`supervisor_slot::SupervisorSlot`]（D-P0C 拆分承载）。
    pub supervisor_slot: supervisor_slot::SupervisorSlot,
    /// WS 广播器：把 supervisor 线程发来的 [`AppEvent`] 经 [`ws::app_event_to_ws_frame`]
    /// 投影后转发给所有 `/ws/runtime` 与 `/ws/state` 订阅者。**始终**存在
    /// （空广播器 = 0 订阅者），handler 可无条件调用 `ctx.broadcaster.broadcast(...)`。
    pub broadcaster: crate::web_api::ws::Broadcaster,
    /// 安全上下文（D-P0B 2026-08-29）：dispatch / WS 升级读取决定是否放行。
    /// 默认 = `SecurityContext::new(0, false)`；`start_server` 装配时由
    /// `cli_entry` 用真实 port 覆盖。
    pub security: crate::web_api::security::SecurityContext,
    /// 模型 registry 共享句柄（D3 2026-08-28）。
    /// 启动时 `ServerContext::new` 调用 [`models_routes::default_store`]
    /// 从磁盘加载（缺失 = 空 registry，损坏 = stderr 警告 + 空 registry）。
    pub models: crate::web_api::models_routes::ModelStore,
    /// Mod registry 共享句柄（节点 E5，2026-08-30）。
    /// 启动时 `cli_entry` 装配真实 `ModRegistry`（静态编译的
    /// `AVAILABLE_MOD_FACTORIES` + manifest）；其它路径（测试 / 缺省）
    /// 用空 registry 占位。handler 经 `lock()` 调用 enable/disable/restart/list。
    pub mod_registry: std::sync::Arc<std::sync::Mutex<crate::mod_registry::ModRegistry>>,
    /// 0.3.13：文件夹 Mod 的子进程表（一个 id 至多一个）。
    /// 只有 `POST /api/v1/mods/discovered` 在勾选写盘成功后读写它；
    /// `GET` / 「刷新」/ 扫描函数不碰（执行单 §29）。
    pub folder_processes: std::sync::Arc<crate::folder_spawn::FolderProcesses>,
    /// 0.3.14：浏览器播放忙闸门（`POST /api/v1/playback` 写入）。
    /// 缺省闲；`busy=true` 后 120s 无新上报视为闲（warn 一次，**不丢队列**）。
    /// 外部注入泵的 `ready` 判据来源。
    pub playback_gate: std::sync::Arc<crate::web_api::playback_gate::PlaybackGate>,
    /// desk-pet 拆分 M1（2026-11-21）：HTTP bind 就绪信号（通用宿主能力）。
    ///
    /// `start_server` bind 成功后发布真实端口；前端 Mod（原生桌宠）的 UI
    /// 线程经 `ModServices.readiness` 有界等待它——「bind 失败不留窗口」的
    /// 启动纪律由它落地。缺省（测试 / 未注入）= disabled（publish 为 no-op）。
    pub readiness_signal: live2d_ai_mod_system::HostReadinessSignal,
    /// M1：前端事件 hub（supervisor emit 投影发布 → 前端 Mod UI 线程订阅）。
    ///
    /// 放在 ctx 上是为了**启动装配与 PATCH 动态装配两条路径共享同一个 hub**
    ///（与 `broadcaster` 同款处理）：supervisor 换代后前端订阅不需要重订。
    /// 无订阅者时 publish 接近 no-op。
    pub frontend_events_hub: std::sync::Arc<live2d_ai_mod_system::FrontendEventHub>,
    /// S6（2026-11-29）：协议 2 实例注册表（令牌 → 实例 / 事件环 / 能力）。
    ///
    /// 缺省空注册表：没有协议 2 实例时端点一律 401；cli_entry 装配宿主能力
    /// （playback / speech / 模型目录 / own_config / say / 原生会话）后
    /// /hello 与 /call 才有真实语义。事件环订阅 `frontend_events_hub`，
    /// 因此构造与 with_frontend_events_hub 两处都要 attach。
    pub mod_runtime: std::sync::Arc<crate::web_api::mod_runtime::RuntimeRegistry>,
    /// M1R：Playback 能力源的晚绑定持有者。
    ///
    /// 启动装配与 PATCH 动态装配成功后都往这里 `set` 读数源；
    /// HostChannels 的 `playback` 能力从它现取——「无配置启动 → PATCH 装配
    /// supervisor」后 Mod 拿到的是**新** supervisor 的读数，不是启动期的空实现。
    pub playback_source: crate::web_api::mod_capabilities::PlaybackSource,
    /// M1R4R-5：共享停止状态（停止流程在回收 supervisor **之前**置位；
    /// queued follow-up 在等待/安装/刷 HOST 前检查——生产还有其它强引用，
    /// Weak 不足以证明 stop）。
    pub shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 0.4.6：外部注入 FIFO 队列（**仅打包树**——缺省树的三条前置路由是 404
    /// 存根、没有 push 调用方，故字段也只在 `packed-mods` 特性下存在）。
    #[cfg(feature = "packed-mods")]
    pub external_queue: std::sync::Arc<crate::web_api::external_queue::ExternalQueue>,
}

impl ServerContext {
    /// 构造 server 上下文（启动时调用一次）。
    ///
    /// `dev_mode_override` = `Some(b)` 时**强制**用 `b`（CLI `--dev-mode` 路径）；
    /// `None` 时从 `settings.dev_mode` 派生。安全上下文默认严格模式。
    /// supervisor 槽位初始 = 空 `RwLock<None>`（首次配置闭环场景）。
    pub fn new(
        settings: AppSettings,
        config_path: String,
        dev_mode_override: Option<bool>,
    ) -> Self {
        // M1：空 hub（无订阅者 = publish no-op）；cli_entry 装配真实通道。
        let frontend_events_hub =
            std::sync::Arc::new(live2d_ai_mod_system::FrontendEventHub::new());
        // S6：协议 2 事件环订阅同一个 hub（缺省无协议 2 实例 = 环空转）。
        let mod_runtime = crate::web_api::mod_runtime::RuntimeRegistry::new();
        mod_runtime.attach_hub(std::sync::Arc::clone(&frontend_events_hub));
        Self {
            status_ctx: Arc::new(StatusContext::new(settings, config_path, dev_mode_override)),
            capabilities_ctx: Arc::new(CapabilitiesContext::new()),
            supervisor_slot: supervisor_slot::SupervisorSlot::new(),
            broadcaster: crate::web_api::ws::Broadcaster::new(),
            security: crate::web_api::security::SecurityContext::new(0, false),
            models: crate::web_api::models_routes::default_store(),
            mod_registry: Arc::new(std::sync::Mutex::new(
                crate::mod_registry::ModRegistry::new(&[], &serde_json::json!({})),
            )),
            folder_processes: Arc::new(crate::folder_spawn::FolderProcesses::new()),
            playback_gate: Arc::new(crate::web_api::playback_gate::PlaybackGate::new()),
            // M1：缺省 disabled；cli_entry 装配真实通道（见 with_readiness_signal）。
            readiness_signal: live2d_ai_mod_system::HostReadinessSignal::disabled(),
            frontend_events_hub,
            // S6：协议 2 实例注册表（缺省空；cli_entry 装配能力）。
            mod_runtime,
            // M1R：空持有者；装配路径（启动 / PATCH 动态）成功后 set 读数源。
            playback_source: crate::web_api::mod_capabilities::PlaybackSource::new(),
            // M1R4R-5：显式停止状态（停止流程在回收 supervisor **之前**置位）。
            shutdown: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(feature = "packed-mods")]
            external_queue: Arc::new(crate::web_api::external_queue::ExternalQueue::new()),
        }
    }

    /// 注入 supervisor 句柄（链式 builder；`web` 模式启动时若配置可解析
    /// 则调用）。直接写槽位（写锁短暂持锁）。
    /// 停止流程：置位共享停止状态（**必须在回收 supervisor 之前**调用）。
    pub fn begin_shutdown(&self) {
        self.shutdown
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// 共享停止状态（queued follow-up 在等待/安装/刷 HOST 前检查）。
    pub(crate) fn shutdown_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        std::sync::Arc::clone(&self.shutdown)
    }

    pub fn with_supervisor(self, supervisor: Arc<SupervisorHandle>) -> Self {
        self.supervisor_slot.set(supervisor);
        self
    }

    /// 注入安全上下文（链式 builder）。`cli_entry` 启动时调用，传入真实
    /// 端口 + 是否允许无 Origin 工具客户端（`LIVE2D_AI_ALLOW_NO_ORIGIN`）。
    #[allow(dead_code)] // 由 cli_entry::run_web_mode 装配时调用。
    pub fn with_security(mut self, sec: crate::web_api::security::SecurityContext) -> Self {
        self.security = sec;
        self
    }

    /// 注入 HTTP readiness 信号（链式 builder，M1）：`cli_entry` 装配真实通道，
    /// `start_server` bind 成功后发布端口（前端 Mod 的 UI 线程在等它开窗）。
    pub fn with_readiness_signal(
        mut self,
        signal: live2d_ai_mod_system::HostReadinessSignal,
    ) -> Self {
        self.readiness_signal = signal;
        self
    }

    /// 注入前端事件 hub（链式 builder，M1）：`cli_entry` 在装配 supervisor
    /// **之前**调用——启动路径与 PATCH 动态装配路径共用同一个 hub。
    pub fn with_frontend_events_hub(
        mut self,
        hub: std::sync::Arc<live2d_ai_mod_system::FrontendEventHub>,
    ) -> Self {
        // S6：协议 2 事件环跟同一个 hub（换 hub = 环换代，旧抄写线程自行退出）。
        self.mod_runtime.attach_hub(std::sync::Arc::clone(&hub));
        self.frontend_events_hub = hub;
        self
    }

    /// 注入 Mod registry（链式 builder）。`cli_entry` 在 web 启动时调用，
    /// 传入静态编译的 `AVAILABLE_MOD_FACTORIES` 装配后的 `ModRegistry`。
    pub fn with_mod_registry(mut self, registry: crate::mod_registry::ModRegistry) -> Self {
        self.mod_registry = Arc::new(std::sync::Mutex::new(registry));
        self
    }

    /// 替换当前 settings（PATCH 写回成功后调用）。D2 起 D3 模型激活也用。
    #[allow(dead_code)]
    pub fn swap_settings(&self, new: AppSettings) {
        self.status_ctx.swap_settings(new);
    }

    /// 触发 supervisor 热重载（仅当槽位非空）。非阻塞幂等。
    ///
    /// D-P0C 语义：槽位空时**不再**静默 no-op——调用方（dispatch）会看
    /// 槽位状态决定 `apply_status`（`NoSupervisor` / 动态创建路径）。
    #[allow(dead_code)] // 保留 API：未来 chat 模式 / egui 路径仍可调用
    pub fn request_reload(&self) {
        if let Some(s) = self.supervisor_slot.try_get() {
            s.reload();
        }
    }

    /// **新**（D-P0C）：从槽位借出当前 supervisor 句柄的 Arc 克隆。
    /// **外挂资料块**（2026-11-16 热槽记忆 M5）：读 `[hotmem].material_path`，
    /// 失败 / 没配 → 空表（不报错、不缓存、不重试）。
    ///
    /// 为什么在 ServerContext 上：草稿端点要它，而它由**配置**决定（不是
    /// supervisor 的状态）；读盘只发生在「查」时，说话路径不碰磁盘。
    pub fn hotmem_material(&self) -> Vec<String> {
        let settings = self.status_ctx.settings_snapshot();
        crate::web_api::hot_material::load_material(
            &self.status_ctx.config_path,
            &settings.hotmem.material_path,
        )
        .unwrap_or_default()
    }

    pub fn try_get_supervisor(&self) -> Option<Arc<SupervisorHandle>> {
        self.supervisor_slot.try_get()
    }

    /// **新**（D-P0C）：在 PATCH 200 写盘成功后由 dispatch 调用——
    /// 试图动态装配 supervisor。详见 [`supervisor_slot::ensure_after_patch`]。
    pub fn ensure_supervisor_after_patch(&self) -> ApplyStatus {
        self.supervisor_slot.ensure_after_patch(
            &self.status_ctx.config_path,
            self.broadcaster.clone(),
            Arc::clone(&self.status_ctx),
            self.mod_registry.clone(),
            // M1：动态装配路径与启动路径共享同一个前端事件 hub 与播放闸门。
            std::sync::Arc::clone(&self.frontend_events_hub),
            std::sync::Arc::clone(&self.playback_gate),
            // M1R：动态装配成功后 Playback 读数装进晚绑定持有者
            //（HostChannels 的 playback 能力从它现取）。
            self.playback_source.clone(),
            self.shutdown_flag(),
        )
    }

    /// **新**（D-P0C）：cli_entry 退出时回收 supervisor 线程。
    pub fn take_supervisor_for_reclaim(&self) -> Option<Arc<SupervisorHandle>> {
        self.supervisor_slot.take()
    }

    /// 语音模式 → 本地引擎去留（2026-10-09）。
    ///
    /// - `[tts].mode == local` → **幂等**启用 `local-tts-melo`：已启用就
    ///   什么都不做（**已有子进程就不再起一个**）；
    /// - `= cloud` → 停掉 `local-tts-melo`（未启用则 no-op）。
    ///
    /// 跑在**后台线程**：停/起子进程都要等（起还要等一个「立刻退出」观察窗），
    /// 而 PATCH 的响应不该被它拖住（计划书 §4）。失败只记日志——本次保存的
    /// 成败由 `apply_status` 与 Mod 状态面各自如实上报，不在这里改判。
    pub fn reconcile_local_tts_mod(&self) {
        use live2d_ai_runtime::settings::TtsMode;
        let mode = self.status_ctx.settings_snapshot().tts.mode;
        let registry = Arc::clone(&self.mod_registry);
        std::thread::spawn(move || {
            let mut reg = match registry.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            let id: &'static str = "local-tts-melo";
            let result = match mode {
                TtsMode::Local => reg.ensure_enabled(id),
                TtsMode::Cloud => reg.ensure_disabled(id),
            };
            match result {
                Ok(true) => {
                    tracing::info!(target: "mod", mode = mode.as_str(), mod_id = id, "语音模式变更：已调整本地引擎");
                }
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(target: "mod", mode = mode.as_str(), mod_id = id, "语音模式变更时调整本地引擎失败：{e}");
                }
            }
        });
    }
}

/// PATCH 写盘后 supervisor 装载/重载状态在 dispatch 层转发（详见
/// [`crate::web_api::dto::ApplyStatus`]）。
pub use crate::web_api::dto::ApplyStatus;

/// 启动 HTTP server（阻塞循环；线程在 caller）。返回 `ListenAddr` 便于测试。
///
/// WS 端点（`/ws/runtime`、`/ws/state`）命中 `is_ws_path` 后直接 `req.upgrade()`
/// 交给 `tungstenite::accept` + `handle_ws_request`，不回标准 dispatch 循环。
///
/// 2026-08-29 拆分：实际循环抽到 [`run_request_loop`]；本函数只做绑定 + 启动 +
/// 打印日志，e2e 测试才能传预绑定 server（port 0）跑循环。
pub fn start_server(ctx: ServerContext, port: u16) -> std::io::Result<tiny_http::ListenAddr> {
    let addr = format!("127.0.0.1:{port}");
    // 2026-10-09：自重启的替身由父进程起，父进程要 `exit` 之后端口才空出来，
    // 所以替身带 [`restart::RESTART_WAIT_ENV`] 重试绑定。**没有这个变量时
    // 行为一字不变**（bind 失败立刻 Err）——「端口被别的程序占了」不会被
    // 这里掩饰成慢启动。
    let wait_ms: u64 = std::env::var(restart::RESTART_WAIT_ENV)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
    #[allow(clippy::io_other_error)]
    let server = loop {
        match Server::http(&addr) {
            Ok(server) => break server,
            Err(e) => {
                if std::time::Instant::now() >= deadline {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        format!("绑定 {addr} 失败: {e}"),
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    };
    let bound = server.server_addr();
    eprintln!("web-api: 已监听 127.0.0.1:{port}");
    // desk-pet 拆分 M1（2026-11-21）：HTTP ready 的**通用**通知——bind 成功、
    // 「已监听」打印之后发布端口。M1R：发布**实际绑定**端口（`--http-port 0`
    // 让内核分配时，请求端口与真实端口不同——发布 0 等于没发布，等它的
    // UI 线程会把「就绪」理解成 0 号端口）。发布早于 run_request_loop，
    // 也早于请求循环。M1 起这里不再打开浏览器。
    let actual_port = actual_bound_port(&bound, port);
    ctx.readiness_signal.publish(actual_port);
    // 无窗是常规启动，不是环境变量开关。门恒关；为真时才会打开网页回退页。
    if crate::host_layout::opens_browser_on_listen() {
        #[cfg(windows)]
        crate::browser::open_launcher_after_listen(actual_port);
    }
    // S6（2026-11-25）：`desk_pet::start_if_armed()` 与 `set_http_port()` 已删除。
    // 桌宠窗现在由 Mod 侧的 `ModRuntime::start` 拉起；窗要的端口经通用能力
    // `HostReadiness` 拿到（`ctx.readiness_signal.publish(actual_port)` 就在上面），
    // 不再是「宿主为某个 Mod 存一个专用全局变量」。

    // **D-P0B**：把监听端口注入 ctx.security；`allow_no_origin` 走环境变量
    // `LIVE2D_AI_ALLOW_NO_ORIGIN`（caller 已在 ctx 里设的 flag 保留）。
    // 这样 cli_entry 不用动；`with_security` 仍可显式覆盖。
    // M1R2：用**实际绑定端口**（`actual_port`），不是请求端口——请求 0
    //（内核分配）时 Origin/WS 校验若拿着 0 去比对，正常浏览器请求会被
    // 当成跨端口而拒绝。
    let allow_no_origin =
        ctx.security.allow_no_origin || crate::web_api::security::read_allow_no_origin_from_env();
    let ctx = ServerContext {
        security: crate::web_api::security::SecurityContext::new(actual_port, allow_no_origin),
        ..ctx
    };

    run_request_loop(server, ctx);
    Ok(bound)
}

/// M1R：从 `ListenAddr` 解析实际绑定端口；解析不出（Unix socket 等）退回
/// 请求端口——HTTP 始终是 IP 监听，退回只是防御性兜底。
fn actual_bound_port(bound: &tiny_http::ListenAddr, requested: u16) -> u16 {
    match bound.clone().to_ip() {
        Some(ip) => ip.port(),
        None => requested,
    }
}

/// 在已绑定的 `tiny_http::Server` 上跑 accept 循环（阻塞）。
///
/// **D5 修复**：WS 升级后立即派生 `"ws-conn"` 线程，主循环不阻塞。
/// **D-P0B**：WS 升级前由 `check_request_origin` 校验 Origin；HTTP
/// mutating 端点 dispatch 前在 [`dispatch_with_security`] 做 Origin + CT
/// 校验。
/// 前置分支的统一出口：**先记分级日志，再 respond**（F-0001-01）。
///
/// 前置路由（a2a / chat session / external chat / voice transcript / mods）与
/// WS 前门（Origin 拒绝 / 方法错）都在 dispatch **之前**返回。从前它们直接
/// respond + continue，于是 dispatch 末尾那条请求级日志对它们一行都不留 ——
/// 「没能形成响应的失败」更是完全不可见，而 AGENTS.md 明令禁止
/// 「新增只 println! 的错误路径 / 排障时一片空白」。
///
/// 分级判据**复用** dispatch 的那一份（>=500 error / >=400 warn / mutating
/// 成功 info / 其余 debug）：同一件事只允许一套解释。
///
/// 路由标签用前置路由自己的稳定名（如 "external.chat"），与响应体 endpoint 字段同源。
fn respond_and_log(
    request: Request,
    method: &Method,
    path: &str,
    route: &str,
    resp: Response<Cursor<Vec<u8>>>,
) {
    dispatch::log_request_outcome(method, path, route, &resp);
    let _ = request.respond(resp);
}

pub fn run_request_loop(server: tiny_http::Server, ctx: ServerContext) {
    // 0.4.6：打包树（`feature = "packed-mods"`）起外部注入队列泵——handler 只
    // `push` 一条原文，泵在 ready 时一次 `pump` 至多一条交给 `supervisor.say`，
    // 不拼接、不清队列。缺省树没有队列字段，也不起线程。
    #[cfg(feature = "packed-mods")]
    let external_pump = crate::web_api::packed_mods::pump::spawn(ctx.clone());
    for mut request in server.incoming_requests() {
        let method = request.method().clone();
        // **带查询串的原始 URL**（日志用）与**剥掉查询串的路径**（路由用）。
        // 两者必须分开：路由是精确匹配，看见 `?limit=200` 就会掉进 501。
        let raw_url = request.url().to_string();
        let path = strip_query(&raw_url).to_string();
        // S6（2026-11-29）：协议 2 事件流 WS——令牌 / Origin / 升级全在
        // mod_runtime::ws 内完成；出错时它自己 respond 并走统一请求日志。
        // 单独分支（不进 is_ws_path）：那是浏览器同源 WS 前门，语义不同。
        if method == Method::Get && path == crate::web_api::mod_runtime::WS_PATH {
            crate::web_api::mod_runtime::handle_events_ws(request, &method, &path, &ctx, &raw_url);
            continue;
        }
        if crate::web_api::ws::is_ws_path(&path) {
            if method == Method::Get {
                // **D-P0B**：Origin 校验**先于** handle_ws_request——这样
                // 403 响应能落盘到客户端（handle_ws_request 内部 consume
                // request 后 caller 无法再 respond）。
                // 先绑成变量再判：若把调用直接放进 `if let` 的 scrutinee，
                // 对 request 的借用会活进成功分支，后面就无法把它 move 给
                // respond_and_log（Rust 2024 的 if-let 临时值规则）。
                let origin_check =
                    crate::web_api::ws::check_request_origin(&request, ctx.security.port);
                if let Err(resp) = origin_check {
                    respond_and_log(request, &method, &path, "ws.origin_reject", resp);
                    continue;
                }
                if path == crate::web_api::render_stream::WS_PATH {
                    if let Err(_resp) = crate::web_api::ws::handle_render_request(request) {
                        tracing::debug!(path = %path, "render WS 升级失败：101 已发，stream 已 drop");
                    }
                    continue;
                }
                let bc = ctx.broadcaster.clone();
                if let Err(_resp) = crate::web_api::ws::handle_ws_request(request, bc) {
                    // 101 已发 + WS 立即关；客户端看到 "connection closed"。
                    // Origin 拒绝 403 路径不归这里（已在上方 respond）。
                    tracing::debug!(
                        path = %path,
                        "WS handle 返回 Err（426 协议不兼容 / 503 超额）；101 已发，stream 已 drop"
                    );
                }
            } else {
                let resp = crate::web_api::ws::ws_method_or_path_error(&method, &path);
                respond_and_log(request, &method, &path, "ws.method_or_path", resp);
            }
            continue;
        }
        // C9（M2）：只读诊断端点——桌面帧流与口型电平的轮询取证。
        // 只读 GET、无副作用、无 Origin 要求；监听本身已限定 loopback。
        if method == Method::Get && path == crate::web_api::render_stream::STATE_PATH {
            let body = crate::web_api::render_stream::render_state_json();
            let resp = Response::from_string(body).with_header(
                tiny_http::Header::from_bytes(
                    &b"Content-Type"[..],
                    &b"application/json; charset=utf-8"[..],
                )
                .expect("Content-Type header"),
            );
            // 走统一出口（分级日志），与其它前置路由同一套解释；
            // 也保持 tests_mod 的「直接 request.respond 计数」断言不变。
            respond_and_log(request, &method, &path, "render.state", resp);
            continue;
        }
        // 节点 E E2：Web 静态资产（/models/* 模型资产 + /render* WASM 渲染页）。
        // 先于 dispatch 处理（纯读盘静态，非 API；GET 无 body 不 consume）。
        if let Some(resp) = crate::web_api::wasm_assets::handle_assets(&method, &path) {
            let _ = request.respond(resp);
            continue;
        }
        // 点火轮（2026-09-10）：Flutter Web 前端（`/app` 与 `/app/*`）。
        // 与 `/render` 同源是本轮闭环的前提（Flutter 侧 iframe 的 postMessage 校验 origin）。
        if let Some(resp) = crate::web_api::flutter_app::handle_flutter_app(&method, &path) {
            let _ = request.respond(resp);
            continue;
        }
        // HTTP：抽 (origin, content_type) → dispatch_with_security。
        let headers = request.headers().to_vec();
        let (origin, content_type) = crate::web_api::security::extract_origin_and_ct(&headers);
        // 外部注入端点的可选鉴权头（Bearer）：与 Origin/CT 一样只抽所需字段。
        let auth_header = headers
            .iter()
            .find(|h| h.field.equiv("Authorization"))
            .map(|h| h.value.as_str().to_string());
        // 0.4.6 / 2026-11-16：语音**识别**端点是二进制正文（≤8 MiB），必须在这里
        // 就接手——下面那条 `read_body_from_request` 是 1 MiB + UTF-8 字符串，
        // 会把一段 WAV 截断并丢字节。判据只看路径与方法，不匹配的照旧走后面。
        if crate::web_api::voice_asr::is_asr_path(&path) {
            let body = crate::web_api::voice_asr::read_audio_body(&mut request);
            let resp = crate::web_api::voice_asr::handle_voice_asr(
                &ctx,
                &method,
                &path,
                body,
                origin.as_deref(),
                content_type.as_deref(),
            );
            if let Some(resp) = resp {
                respond_and_log(request, &method, &path, "voice.asr", resp);
            }
            continue;
        }
        let body_str = read_body_from_request(&mut request);
        // S6（2026-11-29）：协议 2 HTTP 端点（Bearer 令牌，见 mod_runtime::http
        // 头注；前置于 dispatch，不进浏览器同源 API 面）。
        if crate::web_api::mod_runtime::is_http_path(&path) {
            let resp = crate::web_api::mod_runtime::handle_http(
                &ctx,
                &method,
                &path,
                auth_header.as_deref(),
                &body_str,
            );
            respond_and_log(request, &method, &path, "mod.runtime", resp);
            continue;
        }
        // S6：POST /api/v1/mods/discovered 的协议 2 启动门要等子进程 hello
        //（HTTP 回调）。若在 accept 循环里同步等，hello 请求永远进不来 →
        // 必然超时。故本请求交给独立线程处理并 respond，主循环继续收 hello /
        // ready。协议 1 的启动 / 停止行为不变（只是从另一条线程回同一个响应）。
        if method == Method::Post && path == crate::web_api::mods_routes::MODS_DISCOVERED_PATH {
            let ctx_for = ctx.clone();
            let body = body_str;
            let origin = origin.clone();
            let content_type = content_type.clone();
            let method_for_log = method.clone();
            let path_for_log = path.clone();
            let spawned = std::thread::Builder::new()
                .name("mods-discovered".to_string())
                .spawn(move || {
                    let resp = crate::web_api::mods_routes::handle_discovered_select(
                        &ctx_for,
                        &body,
                        origin.as_deref(),
                        content_type.as_deref(),
                    );
                    crate::web_api::respond_and_log(
                        request,
                        &method_for_log,
                        &path_for_log,
                        "mods.discovered",
                        resp,
                    );
                });
            if let Err(err) = spawned {
                tracing::error!(target: "mod", "discovered 处理线程启动失败：{err}");
            }
            continue;
        }
        // 0.4.6：A2A 前置路由经 `mod_front_routes` 编译期分派——缺省树是未挂载
        // 存根（两条路径都 404 `mod_disabled`，同步 respond）；打包树是真实宿主门
        // （GET card 在循环内直答，POST 派生工作线程等上游，见 packed_mods::a2a）。
        // 两条分支都走 `respond_and_log`，保留请求级日志。
        if crate::web_api::a2a_gate::is_a2a_path(&path) {
            let log_method = method.clone();
            let log_path = path.clone();
            crate::web_api::mod_front_routes::handle_a2a_request(
                ctx.clone(),
                method,
                path,
                body_str,
                origin,
                content_type,
                move |resp| respond_and_log(request, &log_method, &log_path, "a2a", resp),
            );
            continue;
        }
        // L1 基座（2026-09-15）：会话 id 宿主能力
        // （GET|POST /api/v1/chat/session）。前置于 dispatch，自身完成
        // loopback + json 校验（详见 chat_routes 头注）。
        // 2026-11-16（热槽记忆 M3）：草稿端点——客户端停顿后发，换热卡。
        // 前置于 dispatch：它像 chat/session 一样自带 Origin/CT 校验，且路径
        // 以 /api/v1/chat/ 开头（不走 `/api/v1/*` 的 501 兜底）。
        if let Some(resp) = crate::web_api::chat_draft::handle_chat_draft(
            ctx.try_get_supervisor().as_deref().map(|h| h.hot_slot()),
            &ctx.hotmem_material(),
            &method,
            &path,
            &body_str,
            origin.as_deref(),
            content_type.as_deref(),
            &ctx.security,
        ) {
            respond_and_log(request, &method, &path, "chat.draft", resp);
            continue;
        }
        if let Some(resp) = crate::web_api::chat_routes::handle_chat_session(
            &ctx,
            &method,
            &path,
            &body_str,
            origin.as_deref(),
            content_type.as_deref(),
        ) {
            respond_and_log(request, &method, &path, "chat.session", resp);
            continue;
        }
        // 0.4.6：外部文本注入端点经 `mod_front_routes` 编译期分派——缺省树是
        // 未挂载存根（404 `mod_disabled`）；打包树入队 + 泵线程逐条 say（一条原文
        // 一次 say，不恢复合并窗口）。
        if let Some(resp) = crate::web_api::mod_front_routes::handle_external_chat(
            &ctx,
            &method,
            &path,
            &body_str,
            origin.as_deref(),
            content_type.as_deref(),
            auth_header.as_deref(),
        ) {
            respond_and_log(request, &method, &path, "external.chat", resp);
            continue;
        }
        // 0.4.6：语音转写注入端点经 `mod_front_routes` 编译期分派——缺省树是
        // 未挂载存根（404 `mod_disabled`）；打包树走 `voice-input` 钉死提交里的
        // 清洗 / 闸门 / 归一化后 say。
        if let Some(resp) = crate::web_api::mod_front_routes::handle_voice_transcript(
            &ctx,
            &method,
            &path,
            &body_str,
            origin.as_deref(),
            content_type.as_deref(),
            auth_header.as_deref(),
        ) {
            respond_and_log(request, &method, &path, "voice.transcript", resp);
            continue;
        }
        // 节点 E5-T3（2026-08-30）：Mod 管理路由（GET /api/v1/mods +
        // POST /api/v1/mods/{id}/{action}）。前置于 dispatch：自身完成
        // loopback + json 校验（GET 不校验 Origin，POST 复用 security 判定）。
        if let Some(resp) = crate::web_api::mods_routes::handle_mods_route(
            &ctx,
            &method,
            &path,
            &body_str,
            origin.as_deref(),
            content_type.as_deref(),
        ) {
            respond_and_log(request, &method, &path, "mods", resp);
            continue;
        }

        let response = dispatch_with_security(
            &ctx,
            &method,
            &path,
            &body_str,
            origin.as_deref(),
            content_type.as_deref(),
        );
        let _ = request.respond(response);
    }
    // 0.4.6：服务停机——通知外部注入泵退出并 join，不留线程跨实例存活。
    #[cfg(feature = "packed-mods")]
    external_pump.stop_and_join();
}

/// 派发（保持 mod.rs 简洁：实际实现见 [`dispatch`] 模块）。
///
/// 旧 API 路径：`web_api::dispatch` / `web_api::dispatch_with_security`
/// 仍可直接调用（re-export）。
#[allow(unused_imports)]
pub use crate::web_api::dispatch::{dispatch, dispatch_with_security};

/// 从 tiny_http request 读 body 字符串（最多 1 MiB；超出截断）。
fn read_body_from_request(request: &mut tiny_http::Request) -> String {
    use std::io::Read;
    const MAX_BYTES: u64 = 1024 * 1024;
    let mut buf = Vec::with_capacity(512);
    let mut limited = request.as_reader().take(MAX_BYTES);
    let _ = limited.read_to_end(&mut buf);
    String::from_utf8(buf).unwrap_or_default()
}

// 错误响应 helper 已拆到 [`responses`] 模块（保持 mod.rs ≤500）。
// 派发函数主体已拆到 [`dispatch`] 模块（D-P0C 2026-08-29）。
//
// 内联测试块已拆到独立 `tests_mod.rs` / `tests_html.rs`（与既有
// `tests_dev_mode.rs` / `tests_reload.rs` 同模式），保持主体可扩展。
