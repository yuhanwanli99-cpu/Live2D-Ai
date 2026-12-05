//! 协议 2 事件流 WS（S6，2026-11-29）。
//!
//! # 一条连接的固定顺序（协议 §2.6）
//!
//! 1. 升级 101 之前先鉴权：Bearer 令牌（或排障用的 ?token=）→ 实例；
//! 2. 连接后**先发一帧 snapshot**（权威）——客户端据此初始化，不等增量；
//! 3. after=0：只发快照，随后增量；after=N：快照之后补发环内 seq>N 事件
//!    （不重复发 <=N）；环不覆盖 / hub 溢出 / epoch 不符 → 只发 resync 快照；
//! 4. 之后约 30Hz 的 playback（值变才发，但每 100ms 至少一帧保活）、
//!    5s heartbeat（带当前 seq）、有新事件就发 event；
//! 5. 宿主停用 / 卸载前置 shutdown 帧，然后连接关闭（宿主等 ≤2s 再 kill）。
//!
//! WS 上宿主**不解析客户端数据帧**：客户端命令全部走 HTTP（与宿主既有 WS
//! 纪律一致）。客户端发文本会被底层 auto-pong / 丢弃，不影响下行。
//!
//! # Origin
//!
//! 宿主既有 WS 前门对「无 Origin」默认拒绝（浏览器必带 Origin）。协议 2 的
//! 客户端是**本机原生桌宠进程**，天然没有 Origin；本端点的鉴权边界是一次性
//! Bearer 令牌（比 Origin 强），因此：
//! - 带 Origin 的请求仍按既有同源白名单校验（防浏览器误连）；
//! - 不带 Origin 的请求放行（只可能是本机进程，且必须持有令牌）。
//!
//! 这一条是 DESIGN 里「Origin 校验沿用既有非浏览器放行规则」的落地选择，
//! 已在交付报告里写明：若要求 LIVE2D_AI_ALLOW_NO_ORIGIN=1 才能连，桌宠
//! 产品开箱即不可用，而令牌已经把攻击面收到「拿到进程环境的人」。
//!
//! # 超时与关闭
//!
//! 每连接一个写线程（独占 ws）；30Hz 定时器同时驱动 playback / heartbeat /
//! 增量事件。写失败（客户端断开）→ 线程退出、连接计数减一。停止流程只置
//! ShutdownLatch，本线程下一次 tick 发 shutdown 帧后退出。

use std::io::{Read, Write};
use std::sync::{Arc, LazyLock};
use std::thread;
use std::time::{Duration, Instant};

use crate::web_api::task_limit::TaskLimiter;

/// 协议 2 事件流连接上限。
///
/// 每连接一个写线程 + 事件环订阅；不设上限时本机进程可用连接洪峰耗尽线程/内存。
/// 超限在 101 升级**之前**回 503（客户端可重试），不进入连接循环。
const MAX_EVENT_STREAM_CONNECTIONS: usize = 32;
static EVENT_STREAM_LIMITER: LazyLock<Arc<TaskLimiter>> =
    LazyLock::new(|| TaskLimiter::new(MAX_EVENT_STREAM_CONNECTIONS));

use live2d_ai_mod_protocol::{
    FrontendEventInfo, FrontendSnapshotInfo, PlaybackSnapshot, StreamFrame, frame_type,
};
use live2d_ai_mod_system::ModPlayback;
use serde_json::Value;
use tiny_http::{Method, Request, Response};

use super::events::EventRing;
use super::http::{bearer_token, error_body};
use super::registry::{ConnGuard, ShutdownLatch};
use crate::web_api::ServerContext;

/// 事件流路径（协议 §2.6）。
pub(crate) const WS_PATH: &str = "/api/v1/mod-runtime/events";
/// 30Hz 定时器（playback / heartbeat / 增量事件同一节拍）。
pub(crate) const TICK: Duration = Duration::from_millis(33);
/// playback 保活上限：值不变也至少 100ms 一帧。
const PLAYBACK_KEEPALIVE: Duration = Duration::from_millis(100);
/// heartbeat 间隔（协议 §2.6：每 5s）。
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

/// 事件流查询参数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct EventsQuery {
    pub(crate) after: u64,
    pub(crate) epoch: u64,
}

/// 解析 ?after=&epoch=&token= （坏数字 → Err，由调用方回 400）。
pub(crate) fn parse_events_query(raw_url: &str) -> Result<EventsQuery, String> {
    let Some((_, query)) = raw_url.split_once('?') else {
        return Ok(EventsQuery::default());
    };
    let mut parsed = EventsQuery::default();
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        match key {
            "after" => {
                parsed.after = value
                    .parse()
                    .map_err(|err| format!("after 不是非负整数：{err}"))?;
            }
            "epoch" => {
                parsed.epoch = value
                    .parse()
                    .map_err(|err| format!("epoch 不是非负整数：{err}"))?;
            }
            _ => {}
        }
    }
    Ok(parsed)
}

/// 从查询串取 token（排障用；正常走 Authorization 头）。
pub(crate) fn query_token(raw_url: &str) -> Option<String> {
    let (_, query) = raw_url.split_once('?')?;
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == "token" && !value.is_empty()).then(|| value.to_string())
    })
}

/// 处理 GET /api/v1/mod-runtime/events（鉴权 → Origin → 升级 → 派生写线程）。
///
/// 出错时本函数**自己 respond**（含统一请求日志），成功后 request 已被
/// upgrade 消耗、线程接管连接。
pub(crate) fn handle_events_ws(
    request: Request,
    method: &Method,
    path: &str,
    ctx: &ServerContext,
    raw_url: &str,
) {
    if *method != Method::Get {
        let resp = json_error(
            405,
            error_body("method_not_allowed", "事件流仅支持 GET（WS 升级）"),
        );
        crate::web_api::respond_and_log(request, method, path, "mod.runtime.events", resp);
        return;
    }
    // 1) 令牌：Authorization 优先，其次 ?token=（排障）。
    let auth = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Authorization"))
        .map(|h| h.value.as_str().to_string());
    let token = bearer_token(auth.as_deref()).or_else(|| query_token(raw_url));
    // 2) 令牌分界：没见过 = 401；见过但实例已停 / 已换代 = 403。
    match ctx.mod_runtime.resolve(token.as_deref()) {
        super::registry::Resolve::Active { .. } => {}
        super::registry::Resolve::Stale => {
            let resp = json_error(
                403,
                error_body(
                    "host_context_missing",
                    "该令牌对应的实例已停止或已被新实例取代",
                ),
            );
            crate::web_api::respond_and_log(request, method, path, "mod.runtime.events", resp);
            return;
        }
        super::registry::Resolve::Unauthorized => {
            let resp = json_error(
                401,
                error_body(
                    "unauthorized",
                    "缺少或无效的 Bearer 令牌（LIVE2D_MOD_TOKEN）",
                ),
            );
            crate::web_api::respond_and_log(request, method, path, "mod.runtime.events", resp);
            return;
        }
    }
    let Some(token) = token else {
        let resp = json_error(
            401,
            error_body(
                "unauthorized",
                "缺少或无效的 Bearer 令牌（LIVE2D_MOD_TOKEN）",
            ),
        );
        crate::web_api::respond_and_log(request, method, path, "mod.runtime.events", resp);
        return;
    };
    // 3) Origin：带则必须同源；不带 = 本机原生进程（令牌即鉴权边界，见头注）。
    let origin = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Origin"))
        .map(|h| h.value.as_str().to_string());
    if let Some(origin) = origin.as_deref()
        && !crate::web_api::security::is_same_loopback_origin(origin, ctx.security.port)
    {
        let resp = json_error(
            403,
            error_body("origin_denied", "Origin 不在 loopback 同源白名单"),
        );
        crate::web_api::respond_and_log(request, method, path, "mod.runtime.events", resp);
        return;
    }
    // 4) 查询参数（after / epoch）。
    let query = match parse_events_query(raw_url) {
        Ok(query) => query,
        Err(err) => {
            let resp = json_error(400, error_body("bad_request", &err));
            crate::web_api::respond_and_log(request, method, path, "mod.runtime.events", resp);
            return;
        }
    };
    // 4.5) 有界连接：超过上限在升级前回 503，不进入连接循环。
    let Some(permit) = EVENT_STREAM_LIMITER.try_acquire() else {
        let resp = json_error(
            503,
            error_body(
                "event_stream_busy",
                &format!("事件流连接过多（上限 {MAX_EVENT_STREAM_CONNECTIONS}），请稍后重试"),
            ),
        );
        crate::web_api::respond_and_log(request, method, path, "mod.runtime.events", resp);
        return;
    };
    // 5) 取连接登记（在升级**之前**，确保停止流程一定等得到 shutdown 帧）。
    let Some(access) = ctx.mod_runtime.stream_access(&token) else {
        let resp = json_error(403, error_body("host_context_missing", "实例已回收"));
        crate::web_api::respond_and_log(request, method, path, "mod.runtime.events", resp);
        return;
    };
    let shutdown = Arc::clone(&access.shutdown);
    let guard = access.register();
    let ring = ctx.mod_runtime.event_ring();
    let playback = ctx.mod_runtime.capabilities().playback;
    let snapshot = super::events::snapshot_info(&ctx.frontend_events_hub.snapshot());
    // 6) 101 + tungstenite（与 /ws/render 同款手写握手，避免 tiny_http 双 101）。
    let Some(ws) = upgrade(request) else {
        return;
    };
    let session = StreamSession::new(
        ring,
        snapshot,
        query.after,
        query.epoch,
        shutdown,
        playback,
        Instant::now(),
    );
    let spawned = thread::Builder::new()
        .name("mod-runtime-ws".to_string())
        .spawn(move || {
            let _permit = permit;
            connection_loop(ws, session, guard);
        });
    if let Err(err) = spawned {
        tracing::error!(target: "mod", "事件流连接线程启动失败：{err}");
    }
}

/// 完成 101 握手 + 构造服务端 WebSocket；缺 Sec-WebSocket-Key → None（已回 426）。
fn upgrade(
    request: Request,
) -> Option<tungstenite::WebSocket<Box<dyn tiny_http::ReadWrite + Send>>> {
    let key = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Sec-WebSocket-Key"))
        .map(|h| h.value.to_string());
    let Some(key) = key.filter(|key| !key.is_empty()) else {
        let _ = request.respond(json_error(
            426,
            error_body("ws_upgrade_failed", "WS 升级失败：缺 Sec-WebSocket-Key"),
        ));
        return None;
    };
    let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    let upgrade_resp = Response::empty(101)
        .with_header(
            tiny_http::Header::from_bytes(&b"Upgrade"[..], &b"websocket"[..])
                .expect("Upgrade header"),
        )
        .with_header(
            tiny_http::Header::from_bytes(&b"Connection"[..], &b"Upgrade"[..])
                .expect("Connection header"),
        )
        .with_header(
            tiny_http::Header::from_bytes(&b"Sec-WebSocket-Accept"[..], accept.as_bytes())
                .expect("Sec-WebSocket-Accept header"),
        );
    let stream = request.upgrade("websocket", upgrade_resp);
    Some(tungstenite::WebSocket::from_partially_read(
        stream,
        Vec::new(),
        tungstenite::protocol::Role::Server,
        None,
    ))
}

fn json_error(status: u16, body: Value) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_data(serde_json::to_vec(&body).unwrap_or_default())
        .with_status_code(tiny_http::StatusCode(status))
        .with_header(
            tiny_http::Header::from_bytes(
                &b"Content-Type"[..],
                &b"application/json; charset=utf-8"[..],
            )
            .expect("Content-Type header"),
        )
}

// ------------------------------------------------------------ 可测的会话状态机

/// 一条事件流连接的状态机（纯逻辑，不碰 socket；单测直接驱动 initial_frames/tick）。
pub(crate) struct StreamSession {
    ring: Arc<EventRing>,
    snapshot: FrontendSnapshotInfo,
    after: u64,
    epoch: u64,
    cursor: u64,
    shutdown: Arc<ShutdownLatch>,
    playback: Option<ModPlayback>,
    last_playback: Option<PlaybackSnapshot>,
    last_playback_sent: Instant,
    last_heartbeat: Instant,
    finished: bool,
}

impl StreamSession {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        ring: Arc<EventRing>,
        snapshot: FrontendSnapshotInfo,
        after: u64,
        epoch: u64,
        shutdown: Arc<ShutdownLatch>,
        playback: Option<ModPlayback>,
        now: Instant,
    ) -> Self {
        Self {
            ring,
            snapshot,
            after,
            epoch,
            cursor: 0,
            shutdown,
            playback,
            last_playback: None,
            last_playback_sent: now,
            last_heartbeat: now,
            finished: false,
        }
    }

    /// 首帧序列：snapshot（+ 续接 replay 或 resync）。
    pub(crate) fn initial_frames(&mut self) -> Vec<StreamFrame> {
        let mut frames = vec![frame(frame_type::SNAPSHOT, to_value(&self.snapshot))];
        if self.after == 0 {
            // 新进程：快照即全部；后续增量从快照 seq 之后照常推。
            self.cursor = self.snapshot.last_seq;
            return frames;
        }
        let epoch_mismatch = self.epoch != 0 && self.epoch != self.snapshot.epoch;
        if epoch_mismatch || self.after > self.snapshot.last_seq || !self.ring.covers(self.after) {
            // 环不覆盖 / 换代：只发 resync（客户端无条件采纳快照，丢弃旧 seq）。
            frames.push(frame(frame_type::RESYNC, to_value(&self.snapshot)));
            self.cursor = self.snapshot.last_seq;
            return frames;
        }
        self.cursor = self.after;
        for event in self.ring.replay_after(self.after) {
            self.cursor = self.cursor.max(event.seq);
            frames.push(event_frame(&event));
        }
        frames
    }

    /// 一次 30Hz tick：shutdown 帧 → 增量事件 → playback 保活 → heartbeat。
    pub(crate) fn tick(&mut self, now: Instant) -> Vec<StreamFrame> {
        let mut frames = Vec::new();
        if let Some(reason) = self.shutdown.reason() {
            frames.push(frame(
                frame_type::SHUTDOWN,
                serde_json::json!({ "reason": reason }),
            ));
            self.finished = true;
            return frames;
        }
        for event in self.ring.replay_after(self.cursor) {
            self.cursor = self.cursor.max(event.seq);
            frames.push(event_frame(&event));
        }
        if let Some(playback) = self.playback.as_ref() {
            let reading = super::caps::playback_snapshot_reading(playback);
            let changed = self.last_playback != Some(reading);
            if changed || now.duration_since(self.last_playback_sent) >= PLAYBACK_KEEPALIVE {
                self.last_playback = Some(reading);
                self.last_playback_sent = now;
                frames.push(frame(frame_type::PLAYBACK, to_value(&reading)));
            }
        }
        if now.duration_since(self.last_heartbeat) >= HEARTBEAT_INTERVAL {
            self.last_heartbeat = now;
            frames.push(frame(
                frame_type::HEARTBEAT,
                serde_json::json!({ "seq": self.cursor }),
            ));
        }
        frames
    }

    pub(crate) fn finished(&self) -> bool {
        self.finished
    }
}

fn event_frame(event: &FrontendEventInfo) -> StreamFrame {
    frame(frame_type::EVENT, to_value(event))
}

fn frame(frame_type: &str, data: Value) -> StreamFrame {
    StreamFrame {
        frame_type: frame_type.to_string(),
        data,
    }
}

fn to_value<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

// ------------------------------------------------------------ 连接写线程

fn connection_loop<S>(
    mut ws: tungstenite::WebSocket<S>,
    mut session: StreamSession,
    guard: ConnGuard,
) where
    S: Read + Write + Send + 'static,
{
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !write_frames(&mut ws, session.initial_frames()) {
            return;
        }
        loop {
            thread::sleep(TICK);
            let frames = session.tick(Instant::now());
            if !write_frames(&mut ws, frames) {
                break;
            }
            if session.finished() {
                break;
            }
        }
    }));
    if let Err(payload) = result {
        tracing::error!(
            target: "mod",
            "事件流连接线程 panic：{}",
            panic_message(payload)
        );
    }
    let _ = ws.close(None);
    drop(guard); // 停止流程靠连接计数归零判断 shutdown 帧已发完。
}

fn write_frames<S>(ws: &mut tungstenite::WebSocket<S>, frames: Vec<StreamFrame>) -> bool
where
    S: Read + Write + Send + 'static,
{
    for frame in frames {
        let Ok(text) = serde_json::to_string(&frame) else {
            continue;
        };
        if ws.write(tungstenite::Message::Text(text)).is_err() {
            return false;
        }
    }
    ws.flush().is_ok()
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "未知 panic".to_string()
    }
}

#[cfg(test)]
#[path = "ws_tests.rs"]
mod tests;

#[cfg(test)]
mod event_stream_limit_tests {
    use super::*;

    #[test]
    fn event_stream_connection_cap_is_bounded() {
        assert_eq!(EVENT_STREAM_LIMITER.limit(), MAX_EVENT_STREAM_CONNECTIONS);
    }
}
