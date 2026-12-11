//! HTTP 请求循环（自 `web_api/mod.rs` 拆出，2026-11-29）。
//!
//! 从 mod.rs 拆出的原因：S6 协议 2 新增三条前置分支（事件流 WS、HTTP 端点、
//! `POST /api/v1/mods/discovered` 的独立处理线程）后，mod.rs 越过 1000 行
//! 硬门禁。循环本身就是「method+path 判定 → 前置路由 → dispatch → respond」
//! 这一件事，放一个文件里可读性更好；mod.rs 只留类型 / 路由表 / start_server。
//!
//! # 为什么 `POST /api/v1/mods/discovered` 要交给独立线程
//!
//! 协议 2 的启动门要等子进程的 hello 握手，而 hello 是打到本服务的 HTTP
//! 请求；accept 循环是单线程的，同步等就会自我死锁到超时。因此这一个请求
//! 在读完 body 后派生线程处理并 respond，主循环继续收 hello / ready。
//! 响应出口仍是 `respond_and_log`（分级日志不丢）；协议 1 的启动 / 停止
//! 行为不变（只是从另一条线程回同一个响应）。

use std::io::{Cursor, Read};
use std::sync::{Arc, LazyLock, Mutex};

use tiny_http::{Header, Method, Response, StatusCode};

use super::{ServerContext, dispatch_with_security, respond_and_log, strip_query};
use crate::web_api::task_limit::TaskLimiter;

/// 通用 JSON body 上限（1 MiB）。超限必须 413，不静默截断。
const MAX_BODY_BYTES: u64 = 1024 * 1024;

/// POST /api/v1/mods/discovered 的入口并发上限。
///
/// 协议 2 启动门会派生线程等待子进程 hello/ready；不设上限时，本机进程可以
/// 用请求洪峰把线程数撑爆。上限内派生，超限立刻 429（不排队、不阻塞主循环）。
const MAX_DISCOVERED_CONCURRENCY: usize = 8;
static DISCOVERED_LIMITER: LazyLock<Arc<TaskLimiter>> =
    LazyLock::new(|| TaskLimiter::new(MAX_DISCOVERED_CONCURRENCY));
static MODEL_IMPORT_LIMITER: LazyLock<Arc<TaskLimiter>> = LazyLock::new(|| TaskLimiter::new(1));
static MOD_COMMAND_LIMITER: LazyLock<Arc<TaskLimiter>> = LazyLock::new(|| TaskLimiter::new(4));
static RUNTIME_CALL_LIMITER: LazyLock<Arc<TaskLimiter>> = LazyLock::new(|| TaskLimiter::new(8));

pub fn run_request_loop(server: tiny_http::Server, ctx: ServerContext) {
    // 0.4.6：打包树（`feature = "packed-mods"`）起外部注入队列泵——handler 只
    // `push` 一条原文，泵在 ready 时一次 `pump` 至多一条交给 `supervisor.say`，
    // 不拼接、不清队列。缺省树没有队列字段，也不起线程。
    #[cfg(feature = "packed-mods")]
    let external_pump = crate::web_api::packed_mods::pump::spawn(ctx.clone());
    for request in server.incoming_requests() {
        // C2（2026-12-06）：单条请求的 panic 只损失这一条，不能打死 HTTP 主循环。
        // handle_request 的响应出口仍是 respond_and_log；panic 时连接可能被直接关闭。
        if !run_guarded(|| handle_request(request, &ctx)) {
            tracing::error!(target: "web", "单条请求处理 panic，已兜住；HTTP 主循环继续");
        }
        if ctx.shutdown.load(std::sync::atomic::Ordering::Acquire) {
            super::mod_recovery::stop_all(&ctx);
            break;
        }
    }
    // 0.4.6：服务停机——通知外部注入泵退出并 join，不留线程跨实例存活。
    #[cfg(feature = "packed-mods")]
    external_pump.stop_and_join();
}

/// body 读取失败的原因（全部映射为明确 HTTP 状态，不再静默截断/吞错）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyReadError {
    /// 超过 MAX_BODY_BYTES（413；不截断）。
    TooLarge,
    /// 读 I/O 失败（400；客户端可重试）。
    Io,
    /// 正文不是 UTF-8（400）。
    NotUtf8,
}

impl BodyReadError {
    fn code(self) -> &'static str {
        match self {
            Self::TooLarge => "body_too_large",
            Self::Io => "body_read_failed",
            Self::NotUtf8 => "body_not_utf8",
        }
    }

    fn status(self) -> u16 {
        match self {
            Self::TooLarge => 413,
            Self::Io | Self::NotUtf8 => 400,
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::TooLarge => "请求正文超过 1 MiB 上限；请拆分请求或改用文件上传端点",
            Self::Io => "读取请求正文失败；请重试",
            Self::NotUtf8 => "请求正文不是 UTF-8；JSON 端点要求 UTF-8 编码",
        }
    }
}

/// 从任意 reader 读 UTF-8 body，最多 max_bytes；超限返回 TooLarge（**不截断**）。
fn read_body_from_reader<R: Read>(reader: R, max_bytes: u64) -> Result<String, BodyReadError> {
    let mut buf = Vec::with_capacity(512);
    let limit = max_bytes.saturating_add(1);
    let mut limited = reader.take(limit);
    limited
        .read_to_end(&mut buf)
        .map_err(|_| BodyReadError::Io)?;
    if buf.len() as u64 > max_bytes {
        return Err(BodyReadError::TooLarge);
    }
    String::from_utf8(buf).map_err(|_| BodyReadError::NotUtf8)
}

/// 从 tiny_http request 读通用 JSON body（1 MiB 上限）。
///
/// 有 Content-Length 且已超限时**不读正文**，直接 413；否则最多读上限 +1 字节
/// 用于判定超限。读失败 / 非 UTF-8 一律显式报错，不再静默变成空串。
fn read_body_from_request(request: &mut tiny_http::Request) -> Result<String, BodyReadError> {
    if let Some(len) = request.body_length()
        && len as u64 > MAX_BODY_BYTES
    {
        return Err(BodyReadError::TooLarge);
    }
    read_body_from_reader(request.as_reader(), MAX_BODY_BYTES)
}

/// 统一 JSON 错误响应（与 DTO 契约同形：error.code / error.message / error.details）。
fn json_error_response(
    status: StatusCode,
    code: &'static str,
    message: impl Into<String>,
    details: serde_json::Value,
) -> Response<Cursor<Vec<u8>>> {
    let detail = crate::web_api::dto::ErrorDetail::with_details(code, message, details);
    let body = serde_json::to_vec(&crate::web_api::dto::ErrorResponse::new(detail))
        .unwrap_or_else(|_| b"{\"error\":{\"code\":\"internal\"}}".to_vec());
    Response::from_data(body)
        .with_status_code(status)
        .with_header(
            Header::from_bytes(
                &b"Content-Type"[..],
                &b"application/json; charset=utf-8"[..],
            )
            .expect("Content-Type header"),
        )
}

/// body 读取失败的明确响应（413 / 400）。
fn body_error_response(err: BodyReadError) -> Response<Cursor<Vec<u8>>> {
    json_error_response(
        StatusCode(err.status()),
        err.code(),
        err.message(),
        serde_json::json!({"limit_bytes": MAX_BODY_BYTES}),
    )
}

/// 后台任务饱和 / spawn 失败时的可重试响应（429）。
fn busy_response(
    code: &'static str,
    message: impl Into<String>,
    details: serde_json::Value,
) -> Response<Cursor<Vec<u8>>> {
    json_error_response(StatusCode(429), code, message, details)
}

/// 把一条请求的处理包进 catch_unwind：返回 false = 它 panic 了（已兜住）。
///
/// 单独抽出来是为了能在单测里证明兜底真的生效（见本文件 tests）。
fn run_guarded<F: FnOnce()>(f: F) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_ok()
}

enum BackgroundRoute {
    Discovered,
    ModelImport,
    ModCommand,
    ModFrontend,
    RuntimeCall,
}

fn handle_background_request(
    request: tiny_http::Request,
    ctx: &ServerContext,
    route: BackgroundRoute,
    body: String,
    origin: Option<String>,
    content_type: Option<String>,
) {
    let (limiter, limit, task, label, busy_code, unavailable_code) = match route {
        BackgroundRoute::Discovered => (
            &DISCOVERED_LIMITER,
            MAX_DISCOVERED_CONCURRENCY,
            "mods-discovered",
            "mods.discovered",
            "mods_discovered_busy",
            "mods_discovered_unavailable",
        ),
        BackgroundRoute::ModelImport => (
            &MODEL_IMPORT_LIMITER,
            1,
            "model-import",
            "models.import",
            "model_import_busy",
            "model_import_unavailable",
        ),
        BackgroundRoute::ModCommand => (
            &MOD_COMMAND_LIMITER,
            4,
            "mod-command",
            "mods.command",
            "mod_command_busy",
            "mod_command_unavailable",
        ),
        BackgroundRoute::ModFrontend => (
            &MOD_COMMAND_LIMITER,
            4,
            "mod-frontend",
            "mods.frontend",
            "mod_command_busy",
            "mod_command_unavailable",
        ),
        BackgroundRoute::RuntimeCall => (
            &RUNTIME_CALL_LIMITER,
            8,
            "mod-runtime-call",
            "mod.runtime.call",
            "mod_runtime_busy",
            "mod_runtime_unavailable",
        ),
    };
    let method = request.method().clone();
    let path = strip_query(request.url()).to_owned();
    let Some(permit) = limiter.try_acquire() else {
        let response = busy_response(
            busy_code,
            "已有后台任务正在处理，请稍后重试",
            serde_json::json!({"limit": limit}),
        );
        respond_and_log(request, &method, &path, label, response);
        return;
    };

    // Retain the request until the worker starts so spawn failure can still respond.
    let slot = Arc::new(Mutex::new(Some(request)));
    let worker_slot = Arc::clone(&slot);
    let ctx = ctx.clone();
    let worker_method = method.clone();
    let worker_path = path.clone();
    let spawned = std::thread::Builder::new()
        .name(task.to_owned())
        .spawn(move || {
            let _permit = permit;
            let request = worker_slot
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take();
            let Some(request) = request else {
                return;
            };
            let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match route {
                BackgroundRoute::Discovered => {
                    crate::web_api::mods_routes::handle_discovered_select(
                        &ctx,
                        &body,
                        origin.as_deref(),
                        content_type.as_deref(),
                    )
                }
                BackgroundRoute::ModelImport => dispatch_with_security(
                    &ctx,
                    &worker_method,
                    &worker_path,
                    &body,
                    origin.as_deref(),
                    content_type.as_deref(),
                ),
                BackgroundRoute::ModCommand => crate::web_api::mods_routes::handle_mods_route(
                    &ctx,
                    &worker_method,
                    &worker_path,
                    &body,
                    origin.as_deref(),
                    content_type.as_deref(),
                )
                .unwrap_or_else(|| {
                    json_error_response(
                        StatusCode(404),
                        "not_found",
                        "未知功能包路径",
                        serde_json::json!({}),
                    )
                }),
                BackgroundRoute::ModFrontend => crate::web_api::process_routes::handle(
                    &ctx,
                    &request,
                    &worker_path,
                    &body,
                    origin.as_deref(),
                    content_type.as_deref(),
                ),
                BackgroundRoute::RuntimeCall => {
                    let auth = request
                        .headers()
                        .iter()
                        .find(|h| h.field.equiv("Authorization"));
                    crate::web_api::mod_runtime::handle_http(
                        &ctx,
                        &worker_method,
                        &worker_path,
                        auth.map(|h| h.value.as_str()),
                        &body,
                    )
                }
            }))
            .unwrap_or_else(|_| {
                tracing::error!(task, "后台任务处理异常");
                json_error_response(
                    StatusCode(500),
                    unavailable_code,
                    "后台任务处理失败，请稍后重试",
                    serde_json::json!({}),
                )
            });
            respond_and_log(request, &worker_method, &worker_path, label, response);
        });
    if let Err(error) = spawned {
        tracing::error!(task, %error, "后台任务线程启动失败");
        let request = slot
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(request) = request {
            let response = busy_response(
                unavailable_code,
                "后台任务暂不可用，请稍后重试",
                serde_json::json!({}),
            );
            respond_and_log(request, &method, &path, label, response);
        }
    }
}

/// 单条 HTTP 请求的处理体（请求级 panic 由 run_request_loop 的 catch_unwind 兜住）。
///
/// 从循环体原样提取：路由判定 / 前置响应 / dispatch 仍只有这一份实现；
/// 唯一改动是把循环里的 continue 换成 return，语义等价（单条请求结束）。
fn handle_request(mut request: tiny_http::Request, ctx: &ServerContext) {
    let method = request.method().clone();
    // **带查询串的原始 URL**（日志用）与**剥掉查询串的路径**（路由用）。
    // 两者必须分开：路由是精确匹配，看见 `?limit=200` 就会掉进 501。
    let raw_url = request.url().to_string();
    let path = strip_query(&raw_url).to_string();
    // S6（2026-11-29）：协议 2 事件流 WS——令牌 / Origin / 升级全在
    // mod_runtime::ws 内完成；出错时它自己 respond 并走统一请求日志。
    // 单独分支（不进 is_ws_path）：那是浏览器同源 WS 前门，语义不同。
    if method == Method::Get && path == crate::web_api::mod_runtime::WS_PATH {
        crate::web_api::mod_runtime::handle_events_ws(request, &method, &path, ctx, &raw_url);
        return;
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
                return;
            }
            if path == crate::web_api::render_stream::WS_PATH {
                if let Err(_resp) =
                    crate::web_api::ws::handle_render_request(request, ctx.security.port)
                {
                    tracing::debug!(path = %path, "render WS 升级失败：101 已发，stream 已 drop");
                }
                return;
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
        return;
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
        return;
    }
    // 节点 E E2：Web 静态资产（/models/* 模型资产 + /render* WASM 渲染页）。
    // 先于 dispatch 处理（纯读盘静态，非 API；GET 无 body 不 consume）。
    if let Some(resp) = crate::web_api::wasm_assets::handle_assets(&method, &path) {
        let _ = request.respond(resp);
        return;
    }
    // 点火轮（2026-09-10）：Flutter Web 前端（`/app` 与 `/app/*`）。
    // 与 `/render` 同源是本轮闭环的前提（Flutter 侧 iframe 的 postMessage 校验 origin）。
    if let Some(resp) = crate::web_api::flutter_app::handle_flutter_app(&method, &path) {
        let _ = request.respond(resp);
        return;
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
            ctx,
            &method,
            &path,
            body,
            origin.as_deref(),
            content_type.as_deref(),
        );
        if let Some(resp) = resp {
            respond_and_log(request, &method, &path, "voice.asr", resp);
        }
        return;
    }
    let body_str = match read_body_from_request(&mut request) {
        Ok(body) => body,
        Err(err) => {
            let resp = body_error_response(err);
            respond_and_log(request, &method, &path, "body.reject", resp);
            return;
        }
    };
    // S6（2026-11-29）：协议 2 HTTP 端点（Bearer 令牌，见 mod_runtime::http
    // 头注；前置于 dispatch，不进浏览器同源 API 面）。
    if method == Method::Post && path == "/api/v1/mod-runtime/call" {
        handle_background_request(
            request,
            ctx,
            BackgroundRoute::RuntimeCall,
            body_str,
            origin,
            content_type,
        );
        return;
    }
    if crate::web_api::mod_runtime::is_http_path(&path) {
        let resp = crate::web_api::mod_runtime::handle_http(
            ctx,
            &method,
            &path,
            auth_header.as_deref(),
            &body_str,
        );
        respond_and_log(request, &method, &path, "mod.runtime", resp);
        return;
    }
    if crate::web_api::process_routes::is_running(&path) {
        handle_background_request(
            request,
            ctx,
            BackgroundRoute::ModFrontend,
            body_str,
            origin,
            content_type,
        );
        return;
    }
    // Mod discovery waits on a child handshake. Model import copies and parses textures.
    // Neither operation may block the accept loop or the runtime control routes.
    if method == Method::Post {
        let background = match path.as_str() {
            crate::web_api::mods_routes::MODS_DISCOVERED_PATH => Some(BackgroundRoute::Discovered),
            crate::web_api::models_routes::IMPORT_PATH => Some(BackgroundRoute::ModelImport),
            path if path.starts_with("/api/v1/mods/")
                && path.rsplit_once('/').is_some_and(|(_, action)| {
                    matches!(
                        action,
                        "command" | "enable" | "disable" | "restart" | "config"
                    )
                }) =>
            {
                Some(BackgroundRoute::ModCommand)
            }
            _ => None,
        };
        if let Some(route) = background {
            handle_background_request(request, ctx, route, body_str, origin, content_type);
            return;
        }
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
        return;
    }
    // L1 基座（2026-09-15）：会话 id 宿主能力
    // （GET|POST /api/v1/chat/session）。前置于 dispatch，自身完成
    // loopback + json 校验（详见 chat_routes 头注）。
    // 2026-11-16（热槽记忆 M3）：草稿端点——客户端停顿后发，换热卡。
    // 前置于 dispatch：它像 chat/session 一样自带 Origin/CT 校验，且路径
    // 以 /api/v1/chat/ 开头（不走 `/api/v1/*` 的 501 兜底）。
    if let Some(resp) = crate::web_api::shared_draft::handle(
        &method,
        &path,
        &body_str,
        origin.as_deref(),
        content_type.as_deref(),
        &ctx.security,
    ) {
        respond_and_log(request, &method, &path, "chat.shared-draft", resp);
        return;
    }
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
        return;
    }
    if let Some(resp) = crate::web_api::chat_routes::handle_chat_session(
        ctx,
        &method,
        &path,
        &body_str,
        origin.as_deref(),
        content_type.as_deref(),
    ) {
        respond_and_log(request, &method, &path, "chat.session", resp);
        return;
    }
    // 0.4.6：外部文本注入端点经 `mod_front_routes` 编译期分派——缺省树是
    // 未挂载存根（404 `mod_disabled`）；打包树入队 + 泵线程逐条 say（一条原文
    // 一次 say，不恢复合并窗口）。
    if let Some(resp) = crate::web_api::mod_front_routes::handle_external_chat(
        ctx,
        &method,
        &path,
        &body_str,
        origin.as_deref(),
        content_type.as_deref(),
        auth_header.as_deref(),
    ) {
        respond_and_log(request, &method, &path, "external.chat", resp);
        return;
    }
    // 0.4.6：语音转写注入端点经 `mod_front_routes` 编译期分派——缺省树是
    // 未挂载存根（404 `mod_disabled`）；打包树走 `voice-input` 钉死提交里的
    // 清洗 / 闸门 / 归一化后 say。
    if let Some(resp) = crate::web_api::mod_front_routes::handle_voice_transcript(
        ctx,
        &method,
        &path,
        &body_str,
        origin.as_deref(),
        content_type.as_deref(),
        auth_header.as_deref(),
    ) {
        respond_and_log(request, &method, &path, "voice.transcript", resp);
        return;
    }
    // 节点 E5-T3（2026-08-30）：Mod 管理路由（GET /api/v1/mods +
    // POST /api/v1/mods/{id}/{action}）。前置于 dispatch：自身完成
    // loopback + json 校验（GET 不校验 Origin，POST 复用 security 判定）。
    if let Some(resp) = crate::web_api::mods_routes::handle_mods_route(
        ctx,
        &method,
        &path,
        &body_str,
        origin.as_deref(),
        content_type.as_deref(),
    ) {
        respond_and_log(request, &method, &path, "mods", resp);
        return;
    }

    let response = dispatch_with_security(
        ctx,
        &method,
        &path,
        &body_str,
        origin.as_deref(),
        content_type.as_deref(),
    );
    let _ = request.respond(response);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_reader_accepts_a_normal_json_body() {
        let body = read_body_from_reader(Cursor::new(b"{\"a\":1}".to_vec()), 16).unwrap();
        assert_eq!(body, "{\"a\":1}");
    }

    #[test]
    fn body_reader_reports_too_large_instead_of_truncating() {
        let err = read_body_from_reader(Cursor::new(vec![b'a'; 17]), 16).unwrap_err();
        assert_eq!(err, BodyReadError::TooLarge);
        assert_eq!(err.status(), 413);
        assert_eq!(err.code(), "body_too_large");
    }

    #[test]
    fn body_reader_reports_invalid_utf8() {
        let err = read_body_from_reader(Cursor::new(vec![0xff, 0xfe]), 16).unwrap_err();
        assert_eq!(err, BodyReadError::NotUtf8);
        assert_eq!(err.status(), 400);
        assert_eq!(err.code(), "body_not_utf8");
    }

    #[test]
    fn read_failure_is_an_explicit_error() {
        struct FailingReader;
        impl Read for FailingReader {
            fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("模拟读失败"))
            }
        }
        assert_eq!(
            read_body_from_reader(FailingReader, 16).unwrap_err(),
            BodyReadError::Io
        );
    }

    #[test]
    fn too_large_response_is_413_json_contract() {
        let resp = body_error_response(BodyReadError::TooLarge);
        assert_eq!(resp.status_code().0, 413);
        let mut body = String::new();
        resp.into_reader().read_to_string(&mut body).unwrap();
        let value: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["error"]["code"], "body_too_large");
        assert_eq!(value["error"]["details"]["limit_bytes"], MAX_BODY_BYTES);
    }

    #[test]
    fn busy_response_is_429_json_contract() {
        let resp = busy_response(
            "mods_discovered_busy",
            "稍后重试",
            serde_json::json!({"limit": MAX_DISCOVERED_CONCURRENCY}),
        );
        assert_eq!(resp.status_code().0, 429);
        let mut body = String::new();
        resp.into_reader().read_to_string(&mut body).unwrap();
        let value: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["error"]["code"], "mods_discovered_busy");
    }

    #[test]
    fn discovered_limiter_has_a_hard_cap() {
        assert_eq!(DISCOVERED_LIMITER.limit(), MAX_DISCOVERED_CONCURRENCY);
    }

    #[test]
    fn request_panic_is_caught_and_loop_survives() {
        assert!(run_guarded(|| {}), "正常请求应返回 true");
        assert!(
            !run_guarded(|| panic!("模拟 handler panic")),
            "panic 必须被兜住"
        );
        // 再跑一个正常的：证明 panic 之后状态没被污染。
        assert!(run_guarded(|| {}));
    }
}
