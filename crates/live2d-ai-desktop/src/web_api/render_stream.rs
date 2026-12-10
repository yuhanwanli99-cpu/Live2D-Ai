//! WebSocket 发送舞台状态，Windows 共享内存发送预乘 RGBA 像素。

mod mailbox;
mod surface;

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use std::path::PathBuf;

use crate::web_api::desktop_preset::{
    CorePresetSink, DesktopPresetDriver, PresetEvent, RenderEvent, bridge,
};
use crate::web_api::model_root::resolve_model3_in_root;
use crate::web_api::models_routes::{
    ActiveModelState, ModelStore, active_model_state, default_store,
};
use l2d::asset::ModelPackage;
use l2d::model::LoadedModel;
use l2d::renderer::{OffscreenRenderer, RenderError};

/// WS 路径（is_ws_path 与请求循环共用同一常量）。
pub const WS_PATH: &str = "/ws/render";
/// 只读诊断端点（GET；loopback；不需要 Origin）。
pub const STATE_PATH: &str = "/api/v1/render/state";

/// cpal 回调发布的实时口型电平（f32 bits）。**独立静态量**：不初始化 hub、
/// 不分配、不加锁——音频回调线程里只做一次 relaxed store。
static PUBLISHED_MOUTH_BITS: AtomicU32 = AtomicU32::new(0);

/// 音频回调侧发布口型电平（0..1；NaN/负值/超界钳位）。渲染流未启动也安全。
pub fn publish_mouth(value: f32) {
    PUBLISHED_MOUTH_BITS.store(clamp_mouth(value).to_bits(), Ordering::Relaxed);
}

fn clamp_mouth(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// 已发布的口型电平（0..1）。
pub fn published_mouth() -> f32 {
    f32::from_bits(PUBLISHED_MOUTH_BITS.load(Ordering::Relaxed))
}

/// 默认渲染色板宽（M2 桌面舞台默认档；LIVE2D_RENDER_W/H 可覆盖）。
pub const DEFAULT_WIDTH: u32 = 960;
/// 默认渲染色板高。
pub const DEFAULT_HEIGHT: u32 = 540;
/// Default desktop target; actual frame rate is measured separately.
pub const TARGET_FPS: u32 = 60;
/// 外置动作预设表：打包树相对 cwd（与 wasm 渲染面同一份文件）。
pub const PRESETS_REL: &str = "assets/actions/presets.json";

/// 客户端 → 服务端的一行 JSON 解析结果（不认识的消息 = None，只记 debug）。
/// 说明：读侧（客户端→服务端 JSON）尚未接线，见 [spawn_connection] 文档；
/// 解析器与口型 setter 保留给单测与后续接线。
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClientCommand {
    /// 口型电平（已钳位到 0..1）。
    Mouth(f32),
}

/// 解析客户端 JSON。非法/未知一律 None（调用方不断开连接）。
#[allow(dead_code)]
pub fn parse_client_message(text: &str) -> Option<ClientCommand> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let kind = value.get("type")?.as_str()?;
    match kind {
        "mouth" => {
            let raw = value.get("value")?.as_f64()?;
            let level = if raw.is_finite() {
                raw.clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            Some(ClientCommand::Mouth(level))
        }
        _ => None,
    }
}

/// 一个订阅者（= 一条 /ws/render 连接）。
struct Subscriber {
    id: u64,
    tx: Arc<mailbox::Mailbox>,
}

#[derive(Clone, Copy)]
struct Viewport {
    width: u32,
    height: u32,
    scale: f32,
    offset_x: f32,
    offset_y: f32,
    generation: u32,
}

struct Subscribers {
    connections: Vec<Subscriber>,
    model_status: Option<String>,
    viewport: Viewport,
    surface: Option<surface::Surface>,
}

impl Subscribers {
    fn send(&mut self, text: String) {
        self.connections.retain(|sub| sub.tx.send(text.clone()));
        if self.connections.is_empty() {
            self.model_status = None;
            self.surface = None;
        }
    }
}

/// 全局渲染 hub：单例，首个订阅者拉起唯一渲染线程。
pub struct RenderHub {
    subscribers: Mutex<Subscribers>,
    next_id: AtomicU64,
    seq: AtomicU32,
    started: AtomicBool,
    /// 模型选择代数：activate / 文件变化时 +1，帧循环据此即时重载（不等重连）。
    model_generation: AtomicU64,
    target_fps: AtomicU32,
}

impl RenderHub {
    /// 从环境变量取色板尺寸（非法/缺失回默认 960x540）。
    pub fn from_env() -> Self {
        let mut width = env_dimension("LIVE2D_RENDER_W", DEFAULT_WIDTH);
        let mut height = env_dimension("LIVE2D_RENDER_H", DEFAULT_HEIGHT);
        if !valid_viewport(width, height) {
            (width, height) = (DEFAULT_WIDTH, DEFAULT_HEIGHT);
        }
        let target_fps = std::env::var("LIVE2D_RENDER_FPS")
            .ok()
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|fps| (15..=240).contains(fps))
            .unwrap_or(TARGET_FPS);
        Self {
            subscribers: Mutex::new(Subscribers {
                connections: Vec::new(),
                model_status: None,
                viewport: Viewport {
                    width,
                    height,
                    scale: 1.0,
                    offset_x: 0.0,
                    offset_y: 0.0,
                    generation: 0,
                },
                surface: None,
            }),
            next_id: AtomicU64::new(1),
            seq: AtomicU32::new(0),
            started: AtomicBool::new(false),
            model_generation: AtomicU64::new(0),
            target_fps: AtomicU32::new(target_fps),
        }
    }

    /// 色板尺寸 (width, height)。
    pub fn size(&self) -> (u32, u32) {
        let viewport = self.viewport();
        (viewport.width, viewport.height)
    }

    fn viewport(&self) -> Viewport {
        self.subscribers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .viewport
    }

    #[cfg(test)]
    fn set_viewport(&self, size: Option<(u32, u32)>, scale: Option<f32>) -> u32 {
        self.update_viewport(size, scale, None, None)
    }

    fn update_viewport(
        &self,
        size: Option<(u32, u32)>,
        scale: Option<f32>,
        x: Option<f32>,
        y: Option<f32>,
    ) -> u32 {
        let mut subscribers = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        let viewport = &mut subscribers.viewport;
        viewport.scale = scale.unwrap_or(viewport.scale);
        viewport.offset_x = x.unwrap_or(viewport.offset_x);
        viewport.offset_y = y.unwrap_or(viewport.offset_y);
        let Some((width, height)) = size.filter(|size| *size != (viewport.width, viewport.height))
        else {
            return viewport.generation;
        };
        viewport.width = width;
        viewport.height = height;
        viewport.generation = viewport.generation.wrapping_add(1);
        let generation = viewport.generation;
        if let Some(surface) = &subscribers.surface {
            surface.invalidate();
        }
        generation
    }

    /// 已发布帧数（= 最后一次分配的 seq；诊断端点用）。
    pub fn frame_count(&self) -> u32 {
        self.seq.load(Ordering::Relaxed)
    }

    /// 当前订阅者数。
    pub fn subscriber_count(&self) -> usize {
        self.subscribers
            .lock()
            .map(|s| s.connections.len())
            .unwrap_or_else(|e| e.into_inner().connections.len())
    }

    /// 模型选择代数（activate 后由请求线程推进）。
    pub fn model_generation(&self) -> u64 {
        self.model_generation.load(Ordering::SeqCst)
    }

    /// 标记「当前该显示的模型可能变了」，让帧循环立即重载。
    pub fn notify_model_changed(&self) {
        let mut subscribers = self
            .subscribers
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        self.model_generation.fetch_add(1, Ordering::SeqCst);
        subscribers.model_status = None;
        if let Some(surface) = &subscribers.surface {
            surface.invalidate();
        }
    }

    /// 订阅：返回 (订阅 id, 下行接收端)；首个订阅者会拉起渲染线程。
    fn subscribe(self: &Arc<Self>, port: u16) -> (u64, mailbox::Receiver) {
        let (tx, rx) = mailbox::channel();
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut subs) = self.subscribers.lock() {
            let _ = tx.send(r#"{"type":"ready"}"#.to_owned());
            if subs.surface.is_none() {
                match surface::Surface::new(port) {
                    Ok(surface) => subs.surface = Some(surface),
                    Err(error) => {
                        let _ = tx.send(
                            serde_json::json!({
                                "type": "error",
                                "kind": "surface",
                                "message": format!("无法创建共享画面：{error}"),
                            })
                            .to_string(),
                        );
                        return (id, rx);
                    }
                }
            }
            if let Some(surface) = &subs.surface {
                let _ = tx
                    .send(serde_json::json!({"type": "surface", "name": surface.name}).to_string());
            }
            if let Some(status) = &subs.model_status {
                let _ = tx.send(status.clone());
            }
            subs.connections.push(Subscriber { id, tx });
        }
        self.ensure_started();
        (id, rx)
    }

    /// 取消订阅（连接断开时调用）。
    pub fn unsubscribe(&self, id: u64) {
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.connections.retain(|s| s.id != id);
            if subs.connections.is_empty() {
                subs.model_status = None;
                subs.surface = None;
            }
        }
    }

    /// 下行状态消息按顺序发送。
    fn broadcast_text(&self, text: String) {
        let Ok(mut subs) = self.subscribers.lock() else {
            return;
        };
        subs.send(text);
    }

    fn publish_model_status(&self, generation: u64, mut status: serde_json::Value) -> bool {
        let Ok(mut subscribers) = self.subscribers.lock() else {
            return false;
        };
        if self.model_generation() != generation {
            return false;
        }
        if let Some(surface) = &subscribers.surface {
            surface.invalidate();
        }
        status["modelGeneration"] = serde_json::json!(generation as u32);
        let text = status.to_string();
        subscribers.model_status = Some(text.clone());
        subscribers.send(text);
        true
    }

    fn publish_frame(&self, frame: surface::Frame<'_>) -> bool {
        let Ok(subscribers) = self.subscribers.lock() else {
            return false;
        };
        let Some(surface) = &subscribers.surface else {
            return false;
        };
        if self.model_generation() as u32 != frame.model_generation
            || subscribers.viewport.generation != frame.viewport_generation
        {
            return false;
        }
        if surface.publish(&frame) {
            self.seq.store(frame.seq, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    fn record_dropped(&self, count: u32) {
        if count > 0
            && let Ok(subscribers) = self.subscribers.lock()
            && let Some(surface) = &subscribers.surface
        {
            surface.record_dropped(count);
        }
    }

    fn record_fps(&self, generation: u64, viewport: Viewport, fps: f64) {
        if let Ok(mut subscribers) = self.subscribers.lock()
            && self.model_generation() == generation
            && subscribers.viewport.generation == viewport.generation
            && let Some(surface) = &subscribers.surface
        {
            surface.set_fps((fps * 100.0).round() as u32);
            subscribers.send(serde_json::json!({"type": "fps", "fps": fps.round()}).to_string());
        }
    }

    fn broadcast_error(&self, message: impl Into<String>) {
        self.broadcast_error_kind("internal", message);
    }

    /// 带可分类 kind 的错误帧：model_path / model_file / model_parse / model_load /
    /// gpu / render。前端排障与「失败态」文案靠 kind，不靠解析中文 message。
    fn broadcast_error_kind(&self, kind: &str, message: impl Into<String>) {
        let message = message.into();
        tracing::error!(target: "mod", kind, "render 流失败：{message}");
        self.broadcast_text(
            serde_json::json!({"type": "error", "kind": kind, "message": message}).to_string(),
        );
    }

    fn publish_model_error(&self, generation: u64, kind: &str, message: String) {
        tracing::error!(target: "mod", kind, "render 流失败：{message}");
        self.publish_model_status(
            generation,
            serde_json::json!({"type": "error", "kind": kind, "message": message}),
        );
    }

    /// 首个订阅者起渲染线程；已有线程在跑则什么都不做。
    fn ensure_started(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let hub = Arc::clone(self);
        let spawned = thread::Builder::new()
            .name("ws-render-frames".to_string())
            .spawn(move || {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| render_loop(&hub)));
                let stopped_without_subscribers = match result {
                    Ok(stopped) => stopped,
                    Err(payload) => {
                        let message = panic_message(payload);
                        hub.broadcast_error(format!("渲染线程 panic：{message}"));
                        false
                    }
                };
                hub.started.store(false, Ordering::SeqCst);
                if stopped_without_subscribers && hub.subscriber_count() > 0 {
                    hub.ensure_started();
                }
            });
        if let Err(err) = spawned {
            self.started.store(false, Ordering::SeqCst);
            self.broadcast_error(format!("渲染线程启动失败：{err}"));
        }
    }
}

/// 全局 hub（单例；尺寸取环境变量，首个用到时初始化）。
pub fn hub() -> &'static Arc<RenderHub> {
    static HUB: OnceLock<Arc<RenderHub>> = OnceLock::new();
    HUB.get_or_init(|| Arc::new(RenderHub::from_env()))
}

/// 通知渲染流：模型选择已变化（activate 成功后调用；没有运行中的流时为空操作）。
pub fn notify_model_changed() {
    hub().notify_model_changed();
}

/// 渲染线程主体：ready → 选模 → 装载 → 持续出帧；模型变化时自动重载。
///
/// 状态（原生舞台）：
/// - 无模型 / active 文件缺失：发 no-model / model-missing 后**等待**激活，
///   不反复报错、不退出连接；激活（notify_model_changed）后自动装载；
/// - 正在装载：发 loading（带真实 id/url）；
/// - 就绪：发 loaded（真实 id/url）后出帧；
/// - 模型装载失败：发 error 并等待重新激活。出帧失败时由客户端重连。
/// Returns true when the worker stopped because the last connection left.
fn render_loop(hub: &Arc<RenderHub>) -> bool {
    'reload: loop {
        if hub.subscriber_count() == 0 {
            return true;
        }
        let generation = hub.model_generation();
        let choice = match current_choice() {
            Ok(choice) => choice,
            Err(message) => {
                hub.publish_model_error(generation, "model_path", message);
                if !wait_for_change(hub, generation) {
                    return true;
                }
                continue 'reload;
            }
        };
        match &choice {
            ModelChoice::NoModel | ModelChoice::Missing(_) => {
                let (kind, message) = match &choice {
                    ModelChoice::NoModel => (
                        "no-model",
                        "当前未启用模型。请在模型库选择模型，或导入新的皮套。".to_string(),
                    ),
                    ModelChoice::Missing(reason) => (
                        "model-missing",
                        format!("当前激活的模型文件不可用：{reason}。请重新导入并激活。"),
                    ),
                    ModelChoice::Ready(_) => unreachable!(),
                };
                hub.publish_model_status(
                    generation,
                    serde_json::json!({"type": kind, "message": message}),
                );
                if !wait_for_change(hub, generation) {
                    return true;
                }
                continue 'reload;
            }
            ModelChoice::Ready(selection) => {
                let Some(mut renderer) = load_renderer(hub, selection, generation) else {
                    if !wait_for_change(hub, generation) {
                        return true;
                    }
                    continue 'reload;
                };
                match frame_loop(hub, &mut renderer, selection, generation) {
                    FrameLoopOutcome::ModelChanged => continue 'reload,
                    FrameLoopOutcome::NoSubscribers => return true,
                    FrameLoopOutcome::Fatal => return false,
                }
            }
        }
    }
}

/// 等模型选择变化（激活 / 文件变化 / 注册表变化）；订阅者全退返回 false。
fn wait_for_change(hub: &Arc<RenderHub>, generation: u64) -> bool {
    loop {
        if hub.subscriber_count() == 0 {
            return false;
        }
        if hub.model_generation() != generation {
            return true;
        }
        thread::sleep(Duration::from_millis(200));
    }
}

/// 装载一个模型；失败会广播带 kind 的 error 并返回 None。
fn load_renderer(
    hub: &RenderHub,
    selection: &SelectedModel,
    generation: u64,
) -> Option<OffscreenRenderer> {
    if !hub.publish_model_status(
        generation,
        serde_json::json!({
            "type": "loading",
            "model": {"id": selection.id, "url": selection.url},
        }),
    ) {
        return None;
    }
    let package = match ModelPackage::load(&selection.path) {
        Ok(package) => package,
        Err(err) => {
            hub.publish_model_error(
                generation,
                "model_file",
                format!("模型加载失败（{}）：{err}", selection.path.display()),
            );
            return None;
        }
    };
    let loaded = match LoadedModel::resolve(package) {
        Ok(loaded) => loaded,
        Err(err) => {
            hub.publish_model_error(
                generation,
                "model_parse",
                format!("模型运行时解析失败：{err}"),
            );
            return None;
        }
    };
    let (width, height) = hub.size();
    let renderer = match OffscreenRenderer::new_for_model(width, height, &loaded) {
        Ok(renderer) => renderer,
        Err(err) => {
            hub.publish_model_error(generation, "model_load", format!("模型装载失败：{err}"));
            return None;
        }
    };
    let adapter = renderer.gpu_adapter().to_string();
    tracing::info!(
        target: "mod",
        adapter = %adapter,
        width,
        height,
        model = %selection.url,
        "render 流已就绪"
    );
    let current = hub.publish_model_status(
        generation,
        serde_json::json!({
            "type": "loaded",
            "model": {"id": selection.id, "url": selection.url},
            "url": selection.url,
        }),
    );
    current.then_some(renderer)
}

/// 帧循环退出原因。
enum FrameLoopOutcome {
    /// 模型选择变了（激活 / 文件消失 / 注册表变化）：外层重载。
    ModelChanged,
    /// 订阅者全退：线程结束。
    NoSubscribers,
    /// 出帧/步进/编码失败：已广播 error，线程结束。
    Fatal,
}

/// 全视口出图，保留原 16:9 画布按比例放进窗口时的模型大小。
/// 渲染核心已按视口短边等比缩放，因此这里只补旧画布的取景比例。
fn framing_scale(viewport: Viewport) -> f32 {
    let width = viewport.width as f32;
    let height = viewport.height as f32;
    let frame_height = height.min(width * DEFAULT_HEIGHT as f32 / DEFAULT_WIDTH as f32);
    viewport.scale * frame_height / width.min(height)
}

/// 持续出帧主循环；每秒复查一次模型选择（另加代数即时判定）。
fn frame_loop(
    hub: &Arc<RenderHub>,
    renderer: &mut OffscreenRenderer,
    selection: &SelectedModel,
    generation: u64,
) -> FrameLoopOutcome {
    // 动作预设（M2）：桌面渲染与 wasm 渲染面共用同一份 l2d-preset 状态机。
    renderer.core().enable_desktop_blink();
    let mut presets = DesktopPresetDriver::new();
    presets.set_model(&selection.id, renderer.core());
    match std::fs::read_to_string(PRESETS_REL) {
        Ok(text) => match presets.load_table_json(&text) {
            Ok(()) => tracing::info!(target: "mod", path = PRESETS_REL, "桌面动作预设表已加载"),
            Err(err) => {
                tracing::warn!(target: "mod", path = PRESETS_REL, "桌面动作预设表无效，回退内建：{err}")
            }
        },
        Err(err) => tracing::debug!(target: "mod", "未找到桌面动作预设表（{err}），用内建表"),
    }
    // 渲染线程起来时丢掉旧的 action_cue / 生命周期事件，避免把上一场补到现在。
    let _ = bridge().take();
    let mut last_frame_at = Instant::now();

    let expected = format!("ready:{}", selection.url);
    let mut recheck_at = Instant::now() + Duration::from_secs(1);
    let mut last_transform = None;
    let mut last_viewport = None;
    let model_transform = renderer.core().transform();
    let mut next_frame = Instant::now();
    let mut fps_window = Instant::now();
    let mut fps_count: u32 = 0;
    loop {
        if hub.subscriber_count() == 0 {
            return FrameLoopOutcome::NoSubscribers;
        }
        // 激活/切换：代数一变立刻重载，不必等客户端重连。
        if hub.model_generation() != generation {
            return FrameLoopOutcome::ModelChanged;
        }
        // 每秒复查一次选择：覆盖文件被删 / registry 被外部改写等没有代数推进的情况。
        let now = Instant::now();
        if now >= recheck_at {
            recheck_at = now + Duration::from_secs(1);
            match current_choice() {
                Ok(choice) if choice.signature() == expected => {}
                _ => {
                    hub.notify_model_changed();
                    return FrameLoopOutcome::ModelChanged;
                }
            }
        }
        let viewport = hub.viewport();
        if last_viewport != Some(viewport.generation) {
            if let Err(err) = renderer.resize(viewport.width, viewport.height) {
                hub.publish_model_error(generation, "render", format!("视口调整失败：{err}"));
                return FrameLoopOutcome::Fatal;
            }
            last_viewport = Some(viewport.generation);
            fps_count = 0;
            fps_window = Instant::now();
        }

        let view = (
            viewport.generation,
            viewport.scale,
            viewport.offset_x,
            viewport.offset_y,
        );
        if last_transform != Some(view) {
            let scale = framing_scale(viewport);
            let mut transform = model_transform;
            transform.matrix2 = model_transform.matrix2 * scale;
            transform.translation = model_transform.translation * scale;
            let shorter = viewport.width.min(viewport.height) as f32;
            transform.translation.x += 2.0 * viewport.offset_x * viewport.width as f32 / shorter;
            transform.translation.y -= 2.0 * viewport.offset_y * viewport.height as f32 / shorter;
            renderer.core().set_transform(transform);
            last_transform = Some(view);
        }

        // 口型：宿主播放时钟（cpal 回调发布的 RMS 电平）→ ParamMouthOpenY。
        let settings = super::render_control::current();
        let mouth = if settings.lip_sync {
            (published_mouth() * settings.mouth_sensitivity).min(1.0)
        } else {
            0.0
        };
        renderer.core().set_mouth_open(mouth);
        renderer.core().set_idle_enabled(settings.idle_enabled);
        presets.set_scales(settings.scales);

        // 动作预设（M2）：WS 泵投递的 action_cue → 宿主端 preset 状态机。
        // 口型走 set_parameter（input 层），preset 写 final_override 层，互不覆盖；
        // dt 用真实帧间隔，TTL 按墙钟走。
        let preset_events = bridge().take();
        let dt_ms = {
            let now = Instant::now();
            let ms = now.duration_since(last_frame_at).as_secs_f64() * 1000.0;
            last_frame_at = now;
            ms
        };
        {
            let mut sink = CorePresetSink(renderer.core());
            for event in preset_events {
                match event {
                    RenderEvent::Lifecycle(event) => presets.on_lifecycle(event, &mut sink),
                    RenderEvent::Cue(payload) => presets.on_action_cue(&payload, &mut sink),
                }
            }
            if let Some(request) = super::render_control::take_preview() {
                let applied =
                    request.generation == generation && presets.preview(request.preview, &mut sink);
                let _ = request.answer.send(applied);
            }
            presets.frame(dt_ms, &mut sink);
        }
        renderer
            .core()
            .set_authored_frames(presets.authored_frames());
        // 事件级回执（与 web 渲染面同名的 preset-applied / preset-expired）：
        // 会话窗口的预设状态与验收日志都靠它，不新增帧型。
        for event in presets.take_events() {
            let payload = match event {
                PresetEvent::Applied {
                    id,
                    ttl_ms,
                    intensity,
                    epoch,
                    sentence_seq,
                } => serde_json::json!({
                    "type": "preset-applied",
                    "payload": {
                        "id": id,
                        "epoch": epoch,
                        "ttl_ms": ttl_ms.round() as u64,
                        "intensity": intensity.round() as u8,
                        "sentence_seq": sentence_seq,
                        "ts_ms": presets.frames,
                    }
                }),
                PresetEvent::Expired { id } => serde_json::json!({
                    "type": "preset-expired",
                    "payload": {
                        "id": id,
                        "reason": "ttl",
                        "ts_ms": presets.frames,
                    }
                }),
            };
            hub.broadcast_text(payload.to_string());
        }
        // The physics engine subdivides large steps internally. Keep idle
        // motion on the same clock when the target or achieved rate changes.
        let model_dt = if settings.paused {
            0.0
        } else {
            (dt_ms / 1000.0).clamp(0.000_001, 0.2) as f32
        };
        if let Err(err) = renderer.update(model_dt) {
            hub.publish_model_error(generation, "render", format!("模型步进失败：{err}"));
            return FrameLoopOutcome::Fatal;
        }
        if presets.frames.is_multiple_of(15) {
            let mut diag = presets.diag_json();
            let keys = [
                "ParamAngleX",
                "ParamAngleY",
                "ParamAngleZ",
                "ParamBodyAngleX",
                "ParamBodyAngleY",
                "ParamBodyAngleZ",
                "ParamEyeLOpen",
                "ParamEyeROpen",
                "ParamMouthOpenY",
                "ParamMouthForm",
                "ParamBreath",
            ];
            let pose = renderer
                .core()
                .read_pose(&keys)
                .into_iter()
                .collect::<std::collections::BTreeMap<_, _>>();
            diag["pose"] = serde_json::json!(pose);
            bridge().set_diag(diag);
        }
        if let Err(err) =
            publish_completed_frames(hub, renderer, generation, viewport, &mut fps_count)
        {
            hub.publish_model_error(generation, "render", format!("画面读回失败：{err}"));
            return FrameLoopOutcome::Fatal;
        }
        let submitted = renderer.submit_premultiplied_frame(viewport.generation);
        match submitted {
            Ok(true) => {}
            Ok(false) => hub.record_dropped(1),
            Err(err) => {
                hub.publish_model_error(generation, "render", format!("画面提交失败：{err}"));
                return FrameLoopOutcome::Fatal;
            }
        }
        let elapsed = fps_window.elapsed();
        if elapsed >= Duration::from_secs(1) {
            hub.record_fps(
                generation,
                viewport,
                f64::from(fps_count) / elapsed.as_secs_f64(),
            );
            fps_count = 0;
            fps_window = Instant::now();
        }
        next_frame +=
            Duration::from_secs_f64(1.0 / f64::from(hub.target_fps.load(Ordering::Relaxed)));
        while renderer.has_pending_premultiplied_frames() {
            if let Err(err) =
                publish_completed_frames(hub, renderer, generation, viewport, &mut fps_count)
            {
                hub.publish_model_error(generation, "render", format!("画面读回失败：{err}"));
                return FrameLoopOutcome::Fatal;
            }
            let remaining = next_frame.saturating_duration_since(Instant::now());
            if remaining.is_zero() || !renderer.has_pending_premultiplied_frames() {
                break;
            }
            thread::sleep(remaining.min(Duration::from_millis(1)));
        }
        let now = Instant::now();
        if next_frame > now {
            thread::sleep(next_frame - now);
        } else {
            // 错过目标时间后从当前时刻计下一帧。
            next_frame = now;
        }
    }
}

fn publish_completed_frames(
    hub: &RenderHub,
    renderer: &mut OffscreenRenderer,
    generation: u64,
    viewport: Viewport,
    fps_count: &mut u32,
) -> Result<(), RenderError> {
    let skipped = renderer.take_latest_premultiplied_frame(
        |pixels, stride, padded_stride, readback, frame_viewport| {
            let frame = surface::Frame {
                seq: hub.frame_count().wrapping_add(1),
                width: viewport.width,
                height: viewport.height,
                model_generation: generation as u32,
                viewport_generation: frame_viewport,
                readback,
                pixels,
                stride,
                padded_stride,
            };
            if hub.publish_frame(frame) {
                *fps_count += 1;
            } else {
                hub.record_dropped(1);
            }
        },
    )?;
    hub.record_dropped(skipped);
    Ok(())
}

/// 只读诊断 JSON：{frames, subscribers, width, height, mouth}。
///
/// frames = 已广播帧数（seq 终值）；mouth = 最近一次 cpal 发布的口型电平。
pub(super) fn current_generation() -> u64 {
    hub().model_generation()
}

pub fn render_state_json() -> String {
    let hub = hub();
    let (width, height) = hub.size();
    let model = match current_choice() {
        Ok(ModelChoice::Ready(model)) => {
            serde_json::json!({"state": "ready", "id": model.id, "url": model.url})
        }
        Ok(ModelChoice::NoModel) => serde_json::json!({"state": "no-model"}),
        Ok(ModelChoice::Missing(message)) => {
            serde_json::json!({"state": "missing", "message": message})
        }
        Err(message) => serde_json::json!({"state": "error", "message": message}),
    };
    serde_json::json!({
        "frames": hub.frame_count(),
        "subscribers": hub.subscriber_count(),
        "width": width,
        "height": height,
        "target_fps": hub.target_fps.load(Ordering::Relaxed),
        "mouth": published_mouth(),
        "model_generation": hub.model_generation(),
        "model": model,
        "playback": crate::audio::sentence_clock::diag_json(),
        "preset": bridge().diag(),
    })
    .to_string()
}

/// 渲染流当前该显示的模型（id / 静态 URL / 已校验的磁盘路径）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct SelectedModel {
    id: String,
    url: String,
    path: PathBuf,
}

/// 选模结果的三态：有模型 / 从未导入 / active 文件缺失。
#[derive(Debug, Clone, PartialEq, Eq)]
enum ModelChoice {
    Ready(SelectedModel),
    NoModel,
    Missing(String),
}

impl ModelChoice {
    /// 变化判定签名：帧循环每秒复查一次，签名变了就重载。
    fn signature(&self) -> String {
        match self {
            Self::Ready(model) => format!("ready:{}", model.url),
            Self::NoModel => "no-model".to_string(),
            Self::Missing(reason) => format!("missing:{reason}"),
        }
    }
}

/// 生产入口：唯一模型根（model_root）+ 磁盘 registry；**不读 cwd**。
fn current_choice() -> Result<ModelChoice, String> {
    choice_from_store(&default_store())
}

/// 从 ModelStore 解析当前舞台该显示的模型。
///
/// 路径必须落在模型根内（resolve_model3_in_root 做规范化与越界校验）；
/// registry 说 active 但文件不在时由 active_model_state 如实返回 Missing，
/// 不是静默回白模。
fn choice_from_store(store: &ModelStore) -> Result<ModelChoice, String> {
    match active_model_state(store) {
        ActiveModelState::Ready(active) => {
            let rel = active
                .url
                .strip_prefix("/models/")
                .filter(|rel| !rel.is_empty())
                .ok_or_else(|| format!("active 模型 URL 形状异常：{:?}", active.url))?;
            let path = resolve_model3_in_root(&store.assets_root, rel)?;
            Ok(ModelChoice::Ready(SelectedModel {
                id: active.id,
                url: active.url,
                path,
            }))
        }
        ActiveModelState::Missing(reason) => Ok(ModelChoice::Missing(reason)),
        ActiveModelState::None => Ok(ModelChoice::NoModel),
    }
}

/// 一条 /ws/render 连接的写线程体（泛型避免在公开 API 里泄露 tiny_http 的流类型）。
///
/// **只写不读**：tiny_http 的 Request::upgrade 只给出一个 Box<dyn ReadWrite>
/// （不暴露 TcpStream，无法设 socket 读超时），单线程里做阻塞 read 会把帧
/// 写循环饿死。客户端→服务端的 mouth JSON 解析已在本模块 parse_client_message
/// 就绪，等宿主 HTTP 层能给出可分半的 socket（或换 hyper/axum 一类）再接上读
/// 循环；当前 Flutter 侧（5a9725b7）也只收帧、不发 mouth，功能上没有缺口。
pub(crate) fn spawn_connection<S>(ws: tungstenite::WebSocket<S>, port: u16)
where
    S: Read + Write + Send + 'static,
{
    let spawned = thread::Builder::new()
        .name("ws-render-conn".to_string())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                connection_loop(ws, port)
            }));
            if let Err(payload) = result {
                tracing::error!(target: "mod", "ws-render-conn panic：{}", panic_message(payload));
            }
        });
    if let Err(err) = spawned {
        tracing::error!(target: "mod", "ws-render-conn 线程启动失败：{err}");
    }
}

fn connection_loop<S>(mut ws: tungstenite::WebSocket<S>, port: u16)
where
    S: Read + Write + Send + 'static,
{
    let hub = hub();
    let (id, rx) = hub.subscribe(port);
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(text) => {
                if ws.send(tungstenite::Message::Text(text)).is_err() {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // 空闲时也写一次，检测客户端已离开。
                if ws.send(tungstenite::Message::Ping(Vec::new())).is_err() {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    hub.unsubscribe(id);
    let _ = ws.close(None);
}

pub(super) fn valid_viewport(width: u32, height: u32) -> bool {
    (1..=1920).contains(&width)
        && (1..=1920).contains(&height)
        && (width * height * 4) as usize <= surface::CAPACITY
}

pub(super) fn set_viewport(
    size: Option<(u32, u32)>,
    scale: Option<f32>,
    x: Option<f32>,
    y: Option<f32>,
) -> u32 {
    hub().update_viewport(size, scale, x, y)
}

pub(super) fn set_target_fps(fps: u32) {
    hub().target_fps.store(fps, Ordering::Relaxed);
}

/// 环境变量取尺寸（只接受 > 0 的 u32；否则回默认）。
fn env_dimension(key: &str, fallback: u32) -> u32 {
    std::env::var(key)
        .ok()
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(fallback)
}

/// panic payload → 可读字符串。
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
mod tests {
    use super::*;

    #[test]
    fn viewport_limits_fit_the_shared_slot_and_track_changes() {
        assert!(valid_viewport(1920, 1080));
        assert!(valid_viewport(1080, 1920));
        assert!(!valid_viewport(1920, 1081));
        assert!(!valid_viewport(u32::MAX, 1));
        assert!(!valid_viewport(0, 1));
        let hub = RenderHub::from_env();
        assert_eq!(hub.set_viewport(Some((400, 700)), None), 1);
        assert_eq!(hub.size(), (400, 700));
        assert_eq!(hub.set_viewport(Some((400, 700)), None), 1);
        assert_eq!(hub.set_viewport(Some((700, 400)), None), 2);
        assert_eq!(hub.set_viewport(None, Some(1.5)), 2);
        assert_eq!(hub.size(), (700, 400));
        assert_eq!(hub.viewport().scale, 1.5);
        assert_eq!(hub.set_viewport(Some((700, 400)), Some(1.5)), 2);
    }

    #[test]
    fn native_viewport_preserves_reference_framing_and_applies_zoom_once() {
        for (width, height, scale, expected) in [
            (1280, 720, 1.0, 720.0),
            (1600, 600, 1.0, 600.0),
            (800, 800, 1.0, 450.0),
            (800, 900, 1.0, 450.0),
            (800, 900, 1.5, 675.0),
        ] {
            let viewport = Viewport {
                width,
                height,
                scale,
                offset_x: 0.0,
                offset_y: 0.0,
                generation: 0,
            };
            let actual = framing_scale(viewport) * width.min(height) as f32;
            assert!(
                (actual - expected).abs() < 0.001,
                "{width}×{height}: {actual}"
            );
        }
    }

    #[test]
    fn parse_client_message_handles_mouth_and_ignores_unknown() {
        assert_eq!(
            parse_client_message(r#"{"type":"mouth","value":0.5}"#),
            Some(ClientCommand::Mouth(0.5))
        );
        assert_eq!(
            parse_client_message(r#"{"type":"mouth","value":9.5}"#),
            Some(ClientCommand::Mouth(1.0))
        );
        assert_eq!(
            parse_client_message(r#"{"type":"mouth","value":-1}"#),
            Some(ClientCommand::Mouth(0.0))
        );
        assert_eq!(parse_client_message(r#"{"type":"hello"}"#), None);
        assert_eq!(parse_client_message("not json"), None);
        assert_eq!(parse_client_message(r#"{"type":"mouth"}"#), None);
    }

    #[test]
    fn publish_mouth_clamps_and_state_numbers_are_consistent() {
        assert_eq!(clamp_mouth(0.5), 0.5);
        assert_eq!(clamp_mouth(-1.0), 0.0);
        assert_eq!(clamp_mouth(9.0), 1.0);
        assert_eq!(clamp_mouth(f32::NAN), 0.0);
        let state: serde_json::Value =
            serde_json::from_str(&render_state_json()).expect("state JSON 应可解析");
        assert_eq!(state["width"].as_u64(), Some(u64::from(hub().size().0)));
        assert_eq!(state["height"].as_u64(), Some(u64::from(hub().size().1)));
        assert!(state["frames"].is_u64());
        assert!(state["subscribers"].is_u64());
        let mouth = state["mouth"].as_f64().expect("mouth 应为数字");
        assert!((0.0..=1.0).contains(&mouth), "mouth={mouth}");
    }

    /// 有内置皮套与可用显卡时，检查模型状态和共享画面实际发布。
    #[cfg(windows)]
    #[test]
    fn hub_streams_ready_loaded_and_a_frame_when_gpu_available() {
        let model = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/models/bai/runtime/bai.model3.json");
        if !model.is_file() {
            println!("SKIP: 未找到模型 {}", model.display());
            return;
        }
        let hub = Arc::new(RenderHub::from_env());
        let (id, rx) = hub.subscribe(0);
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut saw_ready = false;
        let mut saw_surface = false;
        let mut saw_loaded = false;
        while Instant::now() < deadline && !(saw_loaded && hub.frame_count() > 0) {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(text) => {
                    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                    match value["type"].as_str() {
                        Some("ready") => saw_ready = true,
                        Some("surface") => saw_surface = true,
                        Some("loaded") => saw_loaded = true,
                        Some("error" | "no-model" | "model-missing") => {
                            hub.unsubscribe(id);
                            println!("SKIP: 无可用 GPU 或模型：{text}");
                            return;
                        }
                        _ => {}
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        hub.unsubscribe(id);
        assert!(saw_ready && saw_surface && saw_loaded);
        assert!(hub.frame_count() > 0, "共享画面至少发布一帧");
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "render-choice-{tag}-{}-{:x}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn registry_json(active_id: &str, model3_rel_path: &str) -> String {
        format!(
            r#"{{
              "schema_version": 1,
              "active_id": "{active_id}",
              "entries": {{
                "{active_id}": {{
                  "id": "{active_id}",
                  "display_name": "{active_id}",
                  "source": "local_import",
                  "relative_dir": "{active_id}",
                  "model3_rel_path": "{model3_rel_path}",
                  "manifest": {{
                    "version": 3,
                    "moc3_file": "m.moc3",
                    "texture_files": [],
                    "physics_file": null,
                    "display_info_file": null,
                    "layout": {{"center_x": 0.0, "center_y": 0.0, "width": 1.0, "height": 1.0}}
                  }},
                  "display": {{"scale": 1.0, "offset_x": 0.0, "offset_y": 0.0, "rotation": 0.0, "fit_mode": "contain"}},
                  "stage": {{"width": 360, "height": 540, "background_type": "transparent", "background_color": "transparent", "background_image": "", "background_opacity": 1.0}},
                  "imported_at": "2026-12-05T00:00:00Z",
                  "builtin": false
                }}
              }}
            }}"#
        )
    }

    fn store_with_registry(root: &std::path::Path, json: &str) -> ModelStore {
        std::fs::write(root.join("model_registry.json"), json).unwrap();
        ModelStore::from_disk(root.to_path_buf(), root.join("model_registry.json"))
    }

    /// active 模型：id / URL / 磁盘路径都来自同一个根，且路径已规范化。
    #[test]
    fn choice_prefers_the_activated_model_under_the_single_root() {
        let root = temp_dir("active");
        std::fs::create_dir_all(root.join("neko/runtime")).unwrap();
        std::fs::write(root.join("neko/runtime/neko.model3.json"), "{}").unwrap();
        let store = store_with_registry(
            &root,
            &registry_json("neko", "neko/runtime/neko.model3.json"),
        );
        match choice_from_store(&store).unwrap() {
            ModelChoice::Ready(model) => {
                assert_eq!(model.id, "neko");
                assert_eq!(model.url, "/models/neko/runtime/neko.model3.json");
                assert!(model.path.ends_with("neko/runtime/neko.model3.json"));
            }
            other => panic!("应选中 active 模型，得到 {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 从未导入且没有出厂模型：明确是 NoModel（不是错误）。
    #[test]
    fn choice_reports_no_model_when_nothing_is_imported() {
        let root = temp_dir("none");
        let store = ModelStore::from_disk(root.clone(), root.join("model_registry.json"));
        assert_eq!(choice_from_store(&store).unwrap(), ModelChoice::NoModel);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// active 文件被删：报 Missing（带原因），不静默回白模。
    #[test]
    fn choice_reports_missing_when_the_active_file_is_gone() {
        let root = temp_dir("missing");
        let store = store_with_registry(
            &root,
            &registry_json("neko", "neko/runtime/neko.model3.json"),
        );
        match choice_from_store(&store).unwrap() {
            ModelChoice::Missing(reason) => assert!(reason.contains("不存在"), "{reason}"),
            other => panic!("应报文件缺失，得到 {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// registry 被篡改成越界路径：选择直接报错，不把渲染线程带到根外。
    #[test]
    fn choice_rejects_an_active_path_outside_the_model_root() {
        let root = temp_dir("escape");
        let outside = root.parent().unwrap().join("outside.model3.json");
        std::fs::write(&outside, "{}").unwrap();
        let store = store_with_registry(&root, &registry_json("neko", "../outside.model3.json"));
        let err = choice_from_store(&store).unwrap_err();
        assert!(err.contains("非普通段") || err.contains("越"), "{err}");
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 代数：激活后 +1，帧循环据此即时重载。
    #[cfg(windows)]
    #[test]
    fn reconnect_replays_the_current_model_status_in_order() {
        let hub = Arc::new(RenderHub::from_env());
        hub.started.store(true, Ordering::SeqCst);
        let (_first_id, _first) = hub.subscribe(18080);
        let generation = hub.model_generation();
        assert!(hub.publish_model_status(generation, serde_json::json!({"type":"no-model"})));

        let (_second_id, second) = hub.subscribe(18080);
        assert!(matches!(second.try_recv(), Ok(text) if text.contains("ready")));
        assert!(matches!(second.try_recv(), Ok(text) if text.contains("surface")));
        assert!(matches!(second.try_recv(), Ok(text) if text.contains("no-model")));

        hub.notify_model_changed();
        assert!(!hub.publish_model_status(generation, serde_json::json!({"type":"error"})));
        let (_third_id, third) = hub.subscribe(18080);
        assert!(matches!(third.try_recv(), Ok(text) if text.contains("ready")));
        assert!(matches!(third.try_recv(), Ok(text) if text.contains("surface")));
        assert!(
            third.try_recv().is_err(),
            "old status cannot replay after a switch"
        );
        assert!(hub.publish_model_status(
            hub.model_generation(),
            serde_json::json!({"type":"loaded","model":{"id":"new"}}),
        ));
        assert!(matches!(third.try_recv(), Ok(text) if text.contains("loaded")));
    }

    #[test]
    fn model_generation_advances_on_notify() {
        let hub = RenderHub::from_env();
        assert_eq!(hub.model_generation(), 0);
        hub.notify_model_changed();
        assert_eq!(hub.model_generation(), 1);
        hub.notify_model_changed();
        assert_eq!(hub.model_generation(), 2);
    }
}
