//! 行数豁免：节点 C P0-1（C4 三分支生命周期 + C3 frame latency 显式设置）合规范畴 ≤1000。
//! `l2d-wasm-demo` — 可选的浏览器 WASM 渲染演示（RFC D10「renderer：提供 WASM demo」）。
//!
//! 平台形态：
//! - **wasm32-unknown-unknown**（真实实现，见下方 [`web`] 模块）：
//!   从 query `?model=<model3 URL>`（缺省 `/models/bai/runtime/bai.model3.json`）
//!   fetch model3 清单 → 按 manifest 引用逐个 fetch moc3/纹理/physics/cdi →
//!   [`l2d::asset::ModelPackage::from_memory_map`]（内存资源构造） +
//!   [`l2d::model::LoadedModel::resolve`]（统一加载路径） → `<canvas>` surface
//!   （WebGPU 后端，WebGL2 回退）→ [`l2d::renderer::GpuContext::from_parts_with_label`]
//!   接入已有 device/queue → [`l2d::renderer::ModelRendererCore`] →
//!   requestAnimationFrame 固定 dt（[`l2d::renderer::FIXED_DT_60HZ`]）
//!   `render_to_view_submit` 直出交换链视图（**实时路径不得调用阻塞的
//!   `render_to_view`——C1/C6/C8 硬门禁「实时调用图不得出现 PollType::Wait」**）；
//! - **native target**（stub）：仅打印运行指引后退出——保证 workspace 的原生
//!   构建/clippy/test 不受影响；本 crate 不做 headless 初始化、不调用 pollster
//!   阻塞、不做帧读回。
//!
//! 错误处理约定：所有可失败步骤都收敛为 `Result<_, String>`，任何失败写入页面
//! `<pre id="status">`（并同步 console.error），绝不 panic、绝不静默吞错；
//! 渲染循环内的致命错误同样写状态栏后停止循环。
//!
//! 文件拆分（wasm-only）：
//! - `main.rs`：本文件——入口、协议 v1 消息桥 / 指针交互与 rAF 调度骨架。
//! - `surface.rs` + `surface/`：渲染面按行为边界分为 `gpu`（surface 协商）、
//!   `render`（单帧状态机与 HUD）、`input`（舞台输入状态与可见效果）、
//!   `idle`（待机生命体征）。
//! - `net.rs`：fetch / URL 工具 / model3.json 引用解析。
//!
//! 交付口径（2026-08-26）：本环境无浏览器/无 GPU 实跑条件，**只完成编译门禁**
//! ——`cargo check -p l2d-wasm-demo --target wasm32-unknown-unknown` 真实通过；
//! 浏览器实跑步骤（`trunk serve --release` 与模型静态目录挂载要求）见本 crate
//! README。Bai 资产**不复制**进本 crate 或任何公共包。

/// 口型开合量换算（**平台无关**：原生与 wasm 都编译，故原生 `cargo test` 可回归）。
///
/// 刻意**不**放在 [`web`] 里——那会被 `#[cfg(target_arch = "wasm32")]` 挡在
/// 原生测试之外，等于没有回归（2026-09-10 实测踩到）。
///
/// 原生 target 下本模块只被 `#[cfg(test)]` 使用（渲染逻辑全在 wasm-only 的
/// [`web`] 里），因此对非 wasm 放宽 `dead_code`——wasm 下仍按常规检查。
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod mouth;

/// model3 清单相对引用的校验 / 拼接（平台无关：原生 cargo test 可回归）。
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod model_ref;

/// 舞台背景的纯逻辑（**平台无关**：原生与 wasm 都编译）。
///
/// 同样刻意**不**放在 wasm-only 的 [`web`] 里——「换算藏在 wasm 门控后面、
/// 原生 `cargo test` 编译不到」这个坑本仓库已经踩过一次（`mouth.rs`）。
/// base64 解码 / cover 比例 / 纯色底回退都在这，详见 `stage_bg.rs` 头注。
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod stage_bg;

/// 动作预设的纯逻辑（**平台无关**：原生与 wasm 都编译）。
///
/// 同 `mouth.rs` / `stage_bg.rs` 的教训：映射表与包络必须原生可测，
/// 否则「预设表改了没人知道」——见 `preset/` 目录头注（`preset/mod.rs`）。
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
/// 动作预设纯逻辑已拆到 l2d-preset（2026-11-27 M2）；
/// 重新导出到 crate 根，保持下面各处的 crate::preset 路径不变。
pub use l2d_preset::preset;

/// 舞台热换模型的状态机（**平台无关**：wasm 渲染面与原生 fake loader 单测共用）。
///
/// 同 `mouth.rs` / `stage_bg.rs` 的教训：0.3.5 的换模逻辑整份住在 wasm-only 的
/// `web/swap.rs` 里，原生 `cargo test` 编译不到 = 没有回归；0.3.6 T1 把它抽出来，
/// 单测覆盖 成功 / 失败 / 旧核心不变 / 连点。
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod swap_core;

fn main() {
    // wasm32：真实入口。
    #[cfg(target_arch = "wasm32")]
    web::start();

    // native：stub——只提示运行方式，不触碰任何 wasm/GPU API。
    #[cfg(not(target_arch = "wasm32"))]
    {
        println!("l2d-wasm-demo 是 wasm32 浏览器渲染演示；当前为 native stub（未接入渲染）。");
        println!("浏览器预览：cd crates/l2d-wasm-demo && trunk serve --release");
        println!("模型静态目录挂载与 ?model= 参数说明见 crates/l2d-wasm-demo/README.md。");
    }
}

/// 浏览器实现入口（仅在 wasm32 下编译；依赖也全部 target-gated，native 构建零 web 栈）。
///
/// 子模块拆分：
/// - [`surface`]：渲染面（`gpu` / `render` / `input` / `idle` 四个行为边界）。
/// - [`net`]：fetch / URL 工具 / 清单解析（详见 `net.rs`）。
#[cfg(target_arch = "wasm32")]
mod web {
    use std::{cell::RefCell, rc::Rc};

    use l2d::model::LoadedModel;
    use l2d::renderer::{FIXED_DT_60HZ, ModelRendererCore, RenderTier};
    use wasm_bindgen::{JsCast, JsValue, closure::Closure};
    use web_sys::{HtmlCanvasElement, MessageEvent};
    // 交互属性（movementX/clientX/deltaY/button 等）通过 js_sys::Reflect 读取，
    // 绕过 web-sys 需额外开启 PointerEvent/WheelEvent 特征的限制（本 crate 仅
    // 允许改动 main.rs/surface.rs，故不改 Cargo.toml）。Reflect 在 js-sys
    // default feature 即有（非 unstable 门控），`js_sys_unstable_apis` 默认 off。
    use js_sys::Reflect;

    pub(crate) mod net;
    pub(crate) mod surface;
    mod swap;

    use surface::{
        FrameSlot, SharedState, adapter_info, canvas_css_metrics, init_gpu, install_resize_handler,
        sync_canvas_size,
    };

    /// 缺省模型清单 URL：约定宿主在 `/models/<...>` 暴露用户合法持有的皮套
    /// （挂载方式见本 crate README）；本仓库不内置、不分发任何模型资产。
    pub(crate) const DEFAULT_MODEL_URL: &str = "/models/bai/runtime/bai.model3.json";

    /// 外置动作预设表 URL（2026-09-16，P1-1）。由桌面端静态路由 `/actions/*`
    /// 映射到 `<cwd>/assets/actions/presets.json`；改了它重开页面即可生效，
    /// 不需要重编 Rust。
    pub(crate) const PRESETS_URL: &str = "/actions/presets.json";

    /// **可选**的字段映射覆盖表（O9）：按 model id 分节；文件不存在 / 校验失败
    /// 一律回退渲染面**内建默认表**（本轮不要求每皮套一份）。
    pub(crate) const FIELD_MAP_URL: &str = "/actions/field_map.json";

    /// 墙钟 `performance.now()`（wasm 单线程；不存在时回 0）。
    ///
    /// 段 A（首个音频之前）没有 stage-clock，字段状态机回落它当 `now_ms`（§6.2）。
    fn wall_now() -> f64 {
        web_sys::window()
            .and_then(|w| w.performance())
            .map(|p| p.now())
            .unwrap_or(0.0)
    }

    /// 页面状态栏 `<pre id="status">`：所有错误与阶段状态的唯一出口。
    pub(crate) fn status(msg: &str) {
        web_sys::console::error_1(&JsValue::from_str(msg));
        let el = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id("status"));
        if let Some(el) = el {
            el.set_text_content(Some(msg));
        }
    }

    /// 协议 v1 上行事件：向父页（Flutter / 宿主）发送 `{version,type,payload}`。
    ///
    /// 非 iframe 时 parent == self，本页 listener 按未知类型忽略，不产生副作用。
    pub(crate) fn emit_event(ty: &str, payload: serde_json::Value) {
        let msg = serde_json::json!({ "version": 1, "type": ty, "payload": payload }).to_string();
        if let Some(win) = web_sys::window()
            && let Ok(Some(parent)) = win.parent()
        {
            let _ = parent.post_message(&JsValue::from_str(&msg), "*");
        }
    }

    /// 安装 wasm panic hook（0.3.6 T1 取证）：把 panic 文本与位置打到 console。
    ///
    /// 为什么自写而不是加依赖：本 crate 的依赖口径是「全 wasm32 常规 web 件」，
    /// 为一行日志引入 `console_error_panic_hook` 不划算；标准库 `set_hook` 在
    /// wasm32 的 panic=abort 下**仍会先调用 hook**，随后才是 trap（`unreachable`）。
    /// 不装它时浏览器只看到 `RuntimeError: unreachable`，拿不到第一行 panic 文本。
    fn install_panic_hook() {
        std::panic::set_hook(Box::new(|info| {
            let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_owned()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "（panic payload 不是字符串）".to_owned()
            };
            let loc = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "<unknown>".to_owned());
            web_sys::console::error_1(&JsValue::from_str(&format!("[panic] {msg} @ {loc}")));
        }));
        web_sys::console::log_1(&JsValue::from_str(
            "[panic hook] installed (wasm32, panic=abort)",
        ));
    }

    /// wasm 入口：把异步启动任务挂到微任务循环（不在顶层阻塞）。
    pub fn start() {
        install_panic_hook();
        wasm_bindgen_futures::spawn_local(async move {
            if let Err(err) = run().await {
                status(&format!("启动失败：{err}"));
                emit_event("error", serde_json::json!({ "message": err }));
            }
        });
    }

    /// fetch model3 清单 → 按 manifest 引用逐个 fetch 资源 → 内存组包 →
    /// [`LoadedModel::resolve`]。供首次加载与换模型复用（P0-2a-3 真实重载）。
    async fn load_model_from_url(
        window: &web_sys::Window,
        model_url: &str,
    ) -> Result<LoadedModel, String> {
        status("正在按 manifest 引用拉取资源…");
        let model3_bytes = net::fetch_bytes(window, model_url)
            .await
            .map_err(|e| format!("清单加载失败（{model_url}）：{e}"))?;
        let refs = net::extract_refs(&model3_bytes)?;
        let mut resources = std::collections::BTreeMap::new();
        let paths = refs.unique_paths();
        let total = paths.len().max(1);
        for (idx, rel) in paths.into_iter().enumerate() {
            // P1（0.3.5）：**先校验引用再 fetch**。绝对路径 / scheme / .. 一律
            // 拒掉，错误信息带上原始引用，便于定位坏 model3。
            let url = net::resolve_relative(model_url, &rel)?;
            let bytes = net::fetch_bytes(window, &url)
                .await
                .map_err(|e| format!("资源 `{rel}` 加载失败（{url}）：{e}"))?;
            resources.insert(rel.clone(), bytes);
            // v1：逐资源进度（宿主可显示加载条）。
            emit_event(
                "progress",
                serde_json::json!({ "phase": "resources", "ratio": (idx + 1) as f64 / total as f64 }),
            );
        }
        // 0.5.0 rc.3：可选每模型 adapter（资产约定 `<model>/adapter.json`）。
        // 取不到（404 / 网络错）一律视为「没有 adapter」→ 回退 binder，绝不阻塞装载；
        // 来源由 `loaded.param_bind.source` 报告（binder / adapter / degraded）。
        let adapter_url = crate::model_ref::adapter_url_for_model(model_url);
        let adapter_bytes = net::fetch_bytes(window, &adapter_url).await.ok();
        let package = l2d::asset::ModelPackage::from_memory_map_with_adapter(
            &model3_bytes,
            &resources,
            adapter_bytes.as_deref(),
        )
        .map_err(|e| format!("ModelPackage::from_memory 失败：{e}"))?;
        LoadedModel::resolve(package).map_err(|e| format!("moc3 解析失败：{e}"))
    }

    /// 加载并校验外置动作预设表（2026-09-16，P1-1）。
    ///
    /// 返回一句可读结果（写进状态栏）：成功说明条数 + 告警；失败说明回退内建表。
    /// 校验规则见 [`crate::preset::PresetTable::from_json`]。
    async fn load_preset_table(state: &SharedState, window: &web_sys::Window) -> String {
        let bytes = match net::fetch_bytes(window, PRESETS_URL).await {
            Ok(b) => b,
            Err(e) => return format!("动作预设表读取失败（{e}），回退内建表"),
        };
        let text = match String::from_utf8(bytes) {
            Ok(t) => t,
            Err(e) => return format!("动作预设表不是 UTF-8（{e}），回退内建表"),
        };
        match crate::preset::PresetTable::from_json(&text) {
            Ok(table) => {
                let n = table.all().len();
                let warnings = table.warnings().to_vec();
                state.borrow_mut().bridge.preset.set_table(table);
                if warnings.is_empty() {
                    format!("动作预设表：{n} 条（外置 {PRESETS_URL}）")
                } else {
                    format!(
                        "动作预设表：{n} 条（外置；{} 条告警：{}）",
                        warnings.len(),
                        warnings.join("；")
                    )
                }
            }
            Err(e) => format!("动作预设表校验失败（{e}），回退内建表"),
        }
    }

    /// 取回**可选**的字段映射覆盖表并按 model id 重建（O9，阶段4c；0.3.6 T2）。
    ///
    /// 文件缺失 / 校验失败不是错误：内建默认表就是本轮「每皮套」的完整映射
    /// （O9 明写「本轮不要求每皮套一份」）。**任何**取不到外置表的路径都回退
    /// **新 model id** 的内建表（绝不沿用旧表）；来源 / 降级原因由平台无关的
    /// [`crate::preset::rebuild_for_model`] 产出（原生 cargo test 覆盖）。
    async fn load_field_map(
        window: &web_sys::Window,
        model_id: &str,
    ) -> crate::preset::FieldMapLoad {
        let fetch =
            crate::preset::OverrideFetch::from_fetch(net::fetch_bytes(window, FIELD_MAP_URL).await);
        crate::preset::rebuild_for_model(model_id, fetch)
    }

    /// 一次性启动流程：fetch 清单 → fetch 资源 → 内存组包 → GPU 初始化 →
    /// 安装 resize 监听 → 进入 rAF 固定 dt 渲染循环。
    async fn run() -> Result<(), String> {
        let window = web_sys::window().ok_or_else(|| "无 window 对象".to_owned())?;
        let canvas: HtmlCanvasElement = window
            .document()
            .and_then(|d| d.get_element_by_id("canvas"))
            .ok_or_else(|| "页面缺 <canvas id=\"canvas\">".to_owned())?
            .dyn_into()
            .map_err(|_| "canvas 元素类型异常".to_owned())?;

        status("正在解析 ?model= 参数…");
        let model_url = net::model_url_from_query(&window);

        status(&format!("正在加载模型清单 {model_url} …"));
        let loaded = load_model_from_url(&window, &model_url).await?;

        let summary = load_summary(&model_url, &loaded);
        // 0.5.0 rc.3：首装 `loaded` 也带可选 `param_bind`（与换模 ack 同形状）。
        let param_bind = loaded.param_bind_report().to_json();

        status(&format!(
            "{summary}\n正在初始化 GPU（WebGPU，不可用时回退 WebGL2）…"
        ));
        let (gpu, adapter, surface_obj, config, adapter_max_dim) =
            init_gpu(&window, &canvas).await?;

        // 0.5.0 rc.6：贴图尺寸 vs 设备纹理上限的可读检查——不足就带可读原因失败，
        // 不静默（浏览器/设备 max_texture_dimension_2d 由 adapter 决定，档位改不了它）。
        let device_limit = gpu.device().limits().max_texture_dimension_2d;
        l2d::renderer::texture_dimension_fits(loaded.texture_max_dimension(), device_limit)
            .map_err(|reason| format!("模型装载失败：{reason}"))?;
        // 非错误提示：贴图最大边超过当前档位时告知用户（档位只影响画布分辨率）。
        let tier_note = l2d::renderer::texture_tier_notice(
            loaded.texture_max_dimension(),
            l2d::renderer::RenderTier::DEFAULT,
        );
        let mut core =
            ModelRendererCore::new(gpu.clone()).map_err(|e| format!("渲染核心创建失败：{e}"))?;
        core.load_model(&loaded)
            .map_err(|e| format!("模型载入渲染核心失败：{e}"))?;
        core.set_viewport(config.width, config.height)
            .map_err(|e| format!("视口设置失败：{e}"))?;

        // 捕获 layout 初始 transform，供 set_transform 每帧在其基础上叠加用户缩放/平移。
        let layout_transform = core.transform();

        // 初始化 RM6 待机生命体征采样器：用当前时间 performance.now() 作为种子，
        // 保证每次加载时待机随机（呼吸周期/眨眼间隔/微表情间隔各不相同）。
        let now_ms = window.performance().map(|p| p.now()).unwrap_or(0.0);
        let idle = surface::IdleState::new(now_ms);

        // 先取尺寸副本（config 即将移入共享态）。
        let (width, height) = (config.width, config.height);
        let state: SharedState = Rc::new(RefCell::new(surface::FrameState {
            core,
            // 背景渲染器要在 gpu/config 被 move 进结构体之前构造。
            background: surface::BackgroundRenderer::new(gpu.device(), config.format),
            surface: surface_obj,
            config,
            gpu,
            canvas: canvas.clone(),
            window: window.clone(),
            validation_streak: 0,
            hud: surface::HudState::default(),
            bridge: surface::BridgeState::default(),
            idle,
            last_layout_transform: layout_transform,
            current_model_url: model_url.clone(),
            model_generation: 0,
            // 0.3.6 T2：首次装载的模型代号 = 1；只有成功换模才 +1。
            model_epoch: 1,
            adapter_max_dim,
            // 运行期重配 surface 时要 `&Adapter`（`get_default_config`）；这里
            // 克隆一份进共享态，`adapter` 本身留给下面的 adapter_info 快照。
            adapter: adapter.clone(),
        }));
        install_resize_handler(&state);

        // 外置动作预设表（2026-09-16，P1-1）：优先 /actions/presets.json。
        // 用户可改幅值 / 周期 / 时长而**不需要重编 Rust**；缺失或校验失败回退内建表。
        let preset_note = load_preset_table(&state, &window).await;
        // 阶段4c（O9）：可选的每皮套字段映射覆盖；缺文件 → 内建默认表。
        // 0.3.6 T2：重建结果带来源报告，供首条 `loaded` 的 field_map 载荷使用。
        let model_id = crate::preset::model_id_from_url(&model_url);
        let crate::preset::FieldMapLoad {
            map: field_map,
            report: field_map_report,
        } = load_field_map(&window, &model_id).await;
        state.borrow_mut().bridge.fields.set_map(field_map);
        let field_map_note = field_map_report.reason.clone();

        // 一次性快照 adapter 信息到 HUD（供 500ms 周期内反复渲染）。
        let (backend, adp_name, is_webgpu) = adapter_info(&adapter);
        state
            .borrow_mut()
            .hud
            .snapshot_adapter(backend, &adp_name, is_webgpu);

        let api = if is_webgpu { "WebGPU" } else { "WebGL2" };
        // 诊断：同时打印「缓冲」与「CSS」两组尺寸——两者宽高比不一致即为模型被压扁的根因。
        let (css_w, css_h, dpr) = canvas_css_metrics(&canvas, &window);
        let tier_line = tier_note
            .map(|note| format!("\n{note}"))
            .unwrap_or_default();
        status(&format!(
            "{summary}\n{preset_note}\n{field_map_note}{tier_line}\nGPU: {backend}/{api} ({adp_name})；画布 缓冲 {width}x{height} / CSS {css_w}x{css_h} @dpr {dpr}\n开始渲染循环（固定 dt {FIXED_DT_60HZ}s / 60Hz 步进）。",
        ));

        install_stage_bridge(&state);
        install_stage_interaction(&state);
        // **协议 v1**：listener 就绪 → `ready`（宿主可开始下发）；模型已进核心 → `loaded`。
        // 0.3.6 T2：首装 model_epoch = 1；loaded 带 model_id 与字段表来源。
        emit_event("ready", serde_json::json!({ "protocol": true }));
        let model_epoch = state.borrow().model_epoch;
        emit_event(
            "loaded",
            serde_json::json!({
                "url": model_url,
                "model_id": model_id,
                "model_epoch": model_epoch,
                "field_map": field_map_report.to_json(),
                "param_bind": param_bind,
            }),
        );
        start_render_loop(state);
        Ok(())
    }

    /// 加载结果摘要（含兼容报告口径：非 v0 锚定档位照常预览但明确标注）。
    fn load_summary(model_url: &str, loaded: &LoadedModel) -> String {
        let m = loaded.manifest();
        let report = loaded.report();
        let v0_note = if report.is_supported_v0() {
            "v0 支持=是".to_owned()
        } else {
            format!(
                "v0 支持=否（兼容问题 {} 条，预览继续）",
                report.issues().len()
            )
        };
        format!(
            "已加载 {model_url}（model3 v{}）：moc3=`{}`，纹理 {} 张，physics={}，pose={}，cdi={}；版本={}，{v0_note}",
            m.version,
            m.moc3_file,
            m.texture_files.len(),
            m.physics_file.as_deref().unwrap_or("-"),
            loaded.package().pose3_file().unwrap_or("-"),
            m.display_info_file.as_deref().unwrap_or("-"),
            loaded
                .handle()
                .moc_version()
                .map(|v| v.to_string())
                .unwrap_or_else(|| "未知".to_owned()),
        )
    }

    /// 注册父页 → WASM 的 message listener（P0-2a-2）：4 类消息写入 bridge 状态。
    /// rAF 循环（另一函数）每帧读取 bridge 产生可见效果。
    /// **R2**：父页已改发 JSON 字符串（stringify）；处理成功后回 `stage-ack` 给父页
    /// （未收 ACK 前父页不得提示"已生效"）。
    fn install_stage_bridge(state: &SharedState) {
        let handler_state = state.clone();
        let closure = Closure::<dyn FnMut(MessageEvent)>::new(move |ev: MessageEvent| {
            // data() → JsValue → String → serde_json::Value（父页 R2 后 stringify）
            let Some(text) = ev.data().as_string() else {
                return;
            };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
                return;
            };
            let Some(raw_kind) = v.get("type").and_then(|t| t.as_str()) else {
                return;
            };
            // **协议 v1（2026-09-10）**：支持 `{version:1,type,payload}` 信封；
            // 无 `payload` 对象时回退为历史扁平消息（字段直接挂在根上）。
            // 归一化后，下面的分支只面对一种形态。
            let payload = v
                .get("payload")
                .filter(|p| p.is_object())
                .cloned()
                .unwrap_or_else(|| v.clone());
            // v1 类型 → 内部分支名（旧类型原样透传，向后兼容）。
            let kind = match raw_kind {
                "sync" => "stage-config",
                "mouth" => "audio-volume",
                "stage" => "stage-config",
                other => other,
            };
            // v1 `sync.payload.model`：换模型入口（等价旧 `load-model`）。
            let sync_model_url = if raw_kind == "sync" {
                payload
                    .get("model")
                    .and_then(|m| m.as_str())
                    .filter(|u| !u.is_empty())
                    .map(|u| u.to_owned())
            } else {
                None
            };
            // 0.3.6 T2：`preset` 帧的模型代号门控——旧 epoch 的 cue 不得落到新模型。
            // 带了 `model_epoch` 且不等于当前值 → Ignore（不写任何参数、不回执）；
            // 不带（旧 Flutter / 旧宿主）按 legacy 接受。
            if kind == "preset"
                && !crate::preset::preset_frame_matches_model(
                    handler_state.borrow().model_epoch,
                    &payload,
                )
            {
                return;
            }
            // 应用消息 → 记录待 ACK 的类型（borrow 结束后回执）。
            let mut applied = false;
            // 阶段4c：字段状态机产生的事件级 ack（borrow 结束后 emit）。
            let mut field_acks: Vec<crate::preset::AckEvent> = Vec::new();
            {
                let mut st = handler_state.borrow_mut();
                st.bridge.msg_recv += 1;
                st.bridge.last_msg = kind.to_string();
                match kind {
                    "stage-config" => {
                        if let Some(s) = payload.get("scale").and_then(|x| x.as_f64()) {
                            st.bridge.scale = (s as f32).clamp(0.5, 2.0);
                        }
                        if let Some(d) = payload.get("dark").and_then(|x| x.as_bool()) {
                            st.bridge.dark = d;
                        }
                        // 舞台纯色底（2026-09-11）：四套主题各自的舞台底经此下发。
                        // 显式空串 = 清掉显式色、回到 `dark` 的默认色；
                        // 非法值同样回落（`normalize_stage_color` 返回 None），
                        // **不拒整条消息**——其余字段照常生效。
                        if let Some(c) = payload.get("stageColor").and_then(|x| x.as_str()) {
                            st.bridge.stage_color = crate::web::surface::normalize_stage_color(c);
                        }
                        if let Some(l) = payload.get("lipSync").and_then(|x| x.as_bool()) {
                            st.bridge.lip_sync = l;
                        }
                        // 口型灵敏度（0..=MAX）：非法/越界值 clamp，不拒绝整条消息。
                        if let Some(s) = payload.get("mouthSensitivity").and_then(|x| x.as_f64())
                            && s.is_finite()
                        {
                            st.bridge.mouth_sensitivity =
                                (s as f32).clamp(0.0, crate::mouth::MAX_MOUTH_SENSITIVITY);
                        }
                        // 动作幅度倍率（2026-09-16 用户可调）：`{head, body, expression}`
                        // 三条独立乘数，缺省/非法 → 1.0，钳 [0.2, 2.2]（`MAX_SCALE`）。
                        // 单独一段、**不拒绝整条消息**——坏值只回落默认。
                        if let Some(obj) = payload.get("actionScales") {
                            // O10：`[action]` 三倍率保持**全局**用户旋钮，
                            // 旧 preset 双槽与 v1 三字段共用同一份。
                            let scales = crate::preset::PresetScales::from_parts(
                                obj.get("head").and_then(|x| x.as_f64()),
                                obj.get("body").and_then(|x| x.as_f64()),
                                obj.get("expression").and_then(|x| x.as_f64()),
                            );
                            st.bridge.preset.set_scales(scales);
                            st.bridge.fields.set_scales(scales);
                        }
                        if let Some(id) = payload.get("idleEnabled").and_then(|x| x.as_bool()) {
                            st.bridge.idle_enabled = id;
                            // 同一个布尔也交给姿态栈：false 时 idle 层停写呼吸
                            // 正弦与 ParamAngleZ 的 ±3° 摆头（见 pose_stack.rs）。
                            st.core.set_idle_enabled(id);
                        }
                        if let Some(ck) = payload.get("clickEnabled").and_then(|x| x.as_bool()) {
                            st.bridge.click_enabled = ck;
                        }
                        // ADR §3.3：渲染档位（4096/8192/16384）；非法值忽略。
                        if let Some(t) = payload.get("tier").and_then(|x| x.as_u64())
                            && let Some(tier) = RenderTier::from_side(t as u32)
                        {
                            st.bridge.tier = tier;
                        }
                        applied = true;
                    }
                    // UI 精修规格 A2：控制条 +/−/复位（主 Agent 设计，wasm listener 落地）。
                    "stage-zoom" => {
                        match payload.get("dir").and_then(|x| x.as_str()).unwrap_or("") {
                            "in" => st.bridge.scale = (st.bridge.scale * 1.1).clamp(0.5, 2.0),
                            "out" => st.bridge.scale = (st.bridge.scale / 1.1).clamp(0.5, 2.0),
                            "reset" => {
                                st.bridge.scale = 1.0;
                                st.bridge.offset_x = 0.0;
                                st.bridge.offset_y = 0.0;
                            }
                            _ => {}
                        }
                        applied = true;
                    }
                    "audio-volume" => {
                        // v1 口型：`mouth.payload.level`；旧协议 `audio-volume.value` 兼容保留。
                        let value = payload
                            .get("level")
                            .or_else(|| payload.get("value"))
                            .and_then(|x| x.as_f64());
                        if let Some(vol) = value {
                            st.bridge.volume = (vol as f32).clamp(0.0, 1.0);
                        }
                        applied = true;
                    }
                    // **动作预设**（P0-1 / P0-2）：Director Mod / 开发工具「动作调试」
                    // 经 Flutter 转发到这里。
                    //   - `id:"none"` → 撤销（从屏幕值放回，到点清槽）；
                    //   - 未知 id → 静默忽略（不回执、不动参数）；
                    //   - 可选 `intensity` / `ttl_ms` / `source`；缺省兼容旧 `{id}`。
                    // 写入走 final_override 层（见 input.rs），到点整批撤销。
                    // v1 协议新增消息：旧渲染面忽略未知 type，故向后兼容。
                    "preset" => {
                        // **阶段4c（编排者冻结的接口）**：`preset` 消息在旧键上只增
                        // `field / x / y / z / hold / at / seq / epoch / sentence_seq`。
                        // 带 `field` 的 v1 cue 走字段化通道；缺 `field` 时语义与今天
                        // **逐字相同**（旧 `preset_id` 路径，V11）。
                        if payload.get("field").is_some() {
                            let epoch = payload
                                .get("epoch")
                                .and_then(|x| x.as_i64())
                                .unwrap_or_else(|| st.bridge.fields.epoch());
                            match crate::preset::FieldCue::from_json(&payload) {
                                Ok(cue) => {
                                    let surface::FrameState { bridge, .. } = &mut *st;
                                    field_acks = bridge.fields.accept_cue(cue, wall_now());
                                }
                                Err(reason) => {
                                    // 非法 cue **不得静默**：回一条可读的 preset-dropped。
                                    field_acks.push(crate::preset::dropped_for_bad_cue(
                                        epoch,
                                        wall_now(),
                                        &payload,
                                        &reason,
                                    ));
                                }
                            }
                            applied = true;
                        } else {
                            // `none` 撤销哨兵：v1 下还要清**三字段**累加器
                            // （§2.6：撤销两个槽 = expression + 头身，回基准）。
                            let is_none = payload.get("id").and_then(|x| x.as_str()).map(str::trim)
                                == Some(crate::preset::REVOKE_ID);
                            let cmd = st.bridge.preset.resolve(
                                payload.get("id").and_then(|x| x.as_str()),
                                payload.get("intensity").and_then(|x| x.as_f64()),
                                payload.get("ttl_ms").and_then(|x| x.as_f64()),
                                payload.get("source").and_then(|x| x.as_str()),
                            );
                            // 起始时刻用 performance.now()（与 tick 的 dt 同源）。
                            let now_ms = wall_now();
                            let surface::FrameState { bridge, core, .. } = &mut *st;
                            if is_none {
                                bridge.fields.revoke_all(&mut surface::CorePresetSink(core));
                            }
                            applied = bridge.preset.handle(
                                cmd,
                                now_ms,
                                &mut surface::CorePresetSink(core),
                            );
                        }
                    }
                    // **stage-clock（O13 冻结）**：前端 → 渲染面
                    // `{version:1,type:"stage-clock",payload:{seg,pos_ms,playing}}`。
                    // 字段状态机用它当 now_ms（段 B）；无此消息时回落墙钟（段 A）。
                    // 段切换 / playing=false → segment-ended（每段恰好一次）。
                    // 高频遥测**不回** stage-ack（只有 segment-ended 会发回）。
                    "stage-clock" => {
                        // O13 的 payload 里 `seg` 是段号（1 起）；没给 seg 时**不**猜
                        // 一个假段号（会白发一条 segment-ended）：停播照常收尾，
                        // 播放中缺段号则忽略这一帧采样。
                        let seg = payload
                            .get("seg")
                            .and_then(|x| x.as_u64())
                            .map(|n| n as u32);
                        let pos_ms = payload
                            .get("pos_ms")
                            .and_then(|x| x.as_f64())
                            .unwrap_or(0.0);
                        let playing = payload
                            .get("playing")
                            .and_then(|x| x.as_bool())
                            .unwrap_or(false);
                        let surface::FrameState { bridge, .. } = &mut *st;
                        if let Some(seg) = seg {
                            field_acks = bridge.fields.on_clock(seg, pos_ms, playing, wall_now());
                        } else if !playing {
                            field_acks = bridge.fields.on_clock(0, pos_ms, false, wall_now());
                        }
                    }
                    // C2：自定义背景图（dataURL；null/empty = 清除）。
                    "stage-bg" => {
                        st.bridge.bg_data_url =
                            match payload.get("dataUrl").and_then(|x| x.as_str()) {
                                Some(u) if !u.is_empty() => Some(u.to_string()),
                                _ => None,
                            };
                        applied = true;
                    }
                    "load-model" => {
                        if let Some(url) = payload.get("url").and_then(|x| x.as_str()) {
                            let url = url.to_owned();
                            applied = true;
                            // 异步换模型：不阻塞 rAF；失败回滚见 spawn_swap_model。
                            swap::spawn_swap_model(handler_state.clone(), url);
                        }
                    }
                    // v1 `destroy`：舞台复位（iframe 由宿主销毁，这里只做状态收尾）。
                    "destroy" => {
                        st.bridge.scale = 1.0;
                        st.bridge.offset_x = 0.0;
                        st.bridge.offset_y = 0.0;
                        st.bridge.volume = 0.0;
                        st.bridge.volume_display = 0.0;
                        // 阶段4c：停止 / 销毁 → 清三字段贡献 + 清 override（不补帧，§9.3）。
                        let surface::FrameState { bridge, core, .. } = &mut *st;
                        bridge.fields.revoke_all(&mut surface::CorePresetSink(core));
                        applied = true;
                    }
                    _ => {} // 未知类型忽略
                }
            } // borrow 作用域结束
            // **阶段4c 事件级 ack**：wire 名由 O13 冻结（preset-applied /
            // preset-replaced / preset-expired / preset-dropped / segment-ended）。
            // 只在这一帧真有事件时发；**不是**每帧状态流（V8）。
            // 0.3.6 T2：全部渲染事件 ack 都盖当前模型代号（既有 `epoch` 语义不变）。
            let model_epoch = handler_state.borrow().model_epoch;
            for event in field_acks {
                let kind = event.kind.wire_type();
                emit_event(kind, event.with_model_epoch(model_epoch).to_json());
            }
            // v1 `sync.payload.model`：异步换模型（与 `load-model` 同一实现）。
            if let Some(url) = sync_model_url {
                swap::spawn_swap_model(handler_state.clone(), url);
            }
            // **R2**：应用成功 → 回 `stage-ack` 给父页（父页收 ACK 前不得提示"已生效"）。
            if applied {
                {
                    let mut st = handler_state.borrow_mut();
                    st.bridge.msg_applied += 1;
                }
                // 2026-10-09：档位（tier）改的是**画布位图尺寸**，而它只在
                // resize 事件或 500ms 兜底定时器里重算 ⇒ 切换档位会「等半秒
                // 才生效」。这里在同一条消息里立刻对齐（尺寸没变时是 no-op，
                // 其余 stage-config 字段不受影响）。
                let _ = sync_canvas_size(&handler_state);
                if let Some(win) = web_sys::window() {
                    let ack = serde_json::json!({
                        "type": "stage-ack",
                        "applied": true,
                        "msg_type": kind,
                        "scale": handler_state.borrow().bridge.scale,
                        "offset_x": handler_state.borrow().bridge.offset_x,
                        "offset_y": handler_state.borrow().bridge.offset_y,
                        "model_epoch": handler_state.borrow().model_epoch,
                    })
                    .to_string();
                    if let Ok(Some(parent)) = win.parent() {
                        let _ = parent.post_message(&JsValue::from_str(&ack), "*");
                    }
                }
            }
        });
        if let Some(window) = web_sys::window() {
            let _ = window
                .add_event_listener_with_callback("message", closure.as_ref().unchecked_ref());
        }
        closure.forget(); // 页面级 listener，长生命周期
    }

    /// 鼠标/触控直接交互（py 版语义对齐）：
    /// - **左键拖动** → 累加平移到 bridge.offset_x/offset_y（CSS 像素）；
    /// - **滚轮** → 放大/缩小 bridge.scale（0.5..2.0，步进 1.1×，以视口中心为锚）；
    /// - **双击** → 重置 scale=1.0 / offset=0；
    /// - wheel 滑块发来的 stage-config.scale 写同一变量，故滚轮与滑块互不冲突。
    ///
    /// 监听器闭包以 `JsValue` 入参（`Closure<dyn FnMut(JsValue)>`），JS 在回调时把
    /// DOM Event 当 JsValue 传进来；属性（movementX/clientX/deltaY/button/pointerId
    /// 等）通过 `js_sys::Reflect` 读取。这绕过了 web-sys 的 PointerEvent/WheelEvent/
    /// MouseEvent 需额外开启 crate feature 的限制（本 crate 仅允许改动 main.rs/
    /// surface.rs，不改 Cargo.toml）。Reflect 属于 js-sys 默认 feature、不受
    /// `js_sys_unstable_apis` 门控，故无需额外依赖。方法调用（preventDefault/
    /// setPointerCapture）亦经 Reflect 取 Function 后 `.call0/.call1`，全部 `.ok()`
    /// 容错，不 panic。listeners `forget()`（页面级，长生命周期），注册失败
    /// `.is_ok()` 吞错不中断。
    fn install_stage_interaction(state: &SharedState) {
        let window = match web_sys::window() {
            Some(w) => w,
            None => return,
        };
        // 拖拽会话状态： dragging + 上上一帧鼠标位置（client 坐标，CSS 像素）。
        #[derive(Clone, Copy, Default)]
        struct DragState {
            dragging: bool,
            last_x: f64,
            last_y: f64,
        }
        let drag: Rc<RefCell<DragState>> = Rc::new(RefCell::new(DragState::default()));

        // 读取 JsValue 事件属性为 f64（失败默认 0）—— web-sys 的 PointerEvent/
        // WheelEvent/MouseEvent 需额外开启 crate feature，本 crate 仅允许改动
        // main.rs/surface.rs（不改 Cargo.toml），故用 js_sys::Reflect 绕行。
        // 闭包以 `JsValue` 入参（`Closure<dyn FnMut(JsValue)>`），JS 把 DOM Event
        // 传进来；Reflect 读字段，任何异常 `.ok()`/`.unwrap_or` 容错，不 panic。
        // 用 `fn`（而非闭包）定义，以便多个 move 闭包共享使用（闭包非 Copy，
        // 不能被多次 move 进不同的监听器）。
        fn f64_field(ev: &JsValue, name: &str) -> f64 {
            Reflect::get(ev, &JsValue::from_str(name))
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
        }
        // 对 JsValue 对象调用无参方法（如 preventDefault）。
        fn call0(ev: &JsValue, name: &str) {
            let _ = (|| {
                let m = Reflect::get(ev, &JsValue::from_str(name)).ok()?;
                let f = m.dyn_into::<js_sys::Function>().ok()?;
                let _ = f.call0(ev);
                Some(())
            })();
        }
        // 对 target 对象调用方法（如 setPointerCapture）。
        fn call_on_target(ev: &JsValue, method: &str, pid: &JsValue) {
            let _ = (|| {
                let target = Reflect::get(ev, &JsValue::from_str("target")).ok()?;
                let m = Reflect::get(&target, &JsValue::from_str(method)).ok()?;
                let f = m.dyn_into::<js_sys::Function>().ok()?;
                let _ = f.call1(&target, pid);
                Some(())
            })();
        }

        // pointerdown（button 0）
        {
            let st = state.clone();
            let drag = drag.clone();
            let closure = Closure::<dyn FnMut(JsValue)>::new(move |ev: JsValue| {
                if f64_field(&ev, "button") != 0.0 {
                    return;
                }
                // B1：clickEnabled=false 时不进入拖拽（模型不因交互移动）。
                if !st.borrow().bridge.click_enabled {
                    return;
                }
                let cx = f64_field(&ev, "clientX");
                let cy = f64_field(&ev, "clientY");
                {
                    let mut d = drag.borrow_mut();
                    d.dragging = true;
                    d.last_x = cx;
                    d.last_y = cy;
                }
                // set_pointer_capture(pointerId) — 鼠标离开 canvas 仍收获后续事件。
                let pid = Reflect::get(&ev, &JsValue::from_str("pointerId"))
                    .ok()
                    .unwrap_or(JsValue::from(0.0));
                call_on_target(&ev, "setPointerCapture", &pid);
            });
            if window
                .add_event_listener_with_callback("pointerdown", closure.as_ref().unchecked_ref())
                .is_ok()
            {
                closure.forget();
            }
        }

        // pointermove（dragging 时累加位移）
        {
            let st = state.clone();
            let drag = drag.clone();
            let closure = Closure::<dyn FnMut(JsValue)>::new(move |ev: JsValue| {
                if !drag.borrow().dragging {
                    return;
                }
                // B1：clickEnabled=false 时忽略拖拽位移（pointerdown 已拦截，双保险）。
                if !st.borrow().bridge.click_enabled {
                    return;
                }
                let d = *drag.borrow();
                // 优先 movementX/movementY（相对位移），回退到 client 差值。
                let mx = f64_field(&ev, "movementX");
                let my = f64_field(&ev, "movementY");
                let (dx, dy) = if mx == 0.0 && my == 0.0 {
                    let cx = f64_field(&ev, "clientX");
                    let cy = f64_field(&ev, "clientY");
                    (cx - d.last_x, cy - d.last_y)
                } else {
                    (mx, my)
                };
                {
                    let mut st = st.borrow_mut();
                    let css_w = st.canvas.client_width().max(1) as f32;
                    let css_h = st.canvas.client_height().max(1) as f32;
                    let dx_ndc = 2.0 * dx as f32 / css_w;
                    let dy_ndc = -2.0 * dy as f32 / css_h;
                    st.bridge.offset_x = (st.bridge.offset_x + dx_ndc).clamp(-1.5, 1.5);
                    st.bridge.offset_y = (st.bridge.offset_y + dy_ndc).clamp(-1.5, 1.5);
                }
                // 更新锚点。
                let mut d2 = drag.borrow_mut();
                d2.last_x = f64_field(&ev, "clientX");
                d2.last_y = f64_field(&ev, "clientY");
            });
            if window
                .add_event_listener_with_callback("pointermove", closure.as_ref().unchecked_ref())
                .is_ok()
            {
                closure.forget();
            }
        }

        // pointerup / pointercancel → 停止拖拽
        {
            let drag = drag.clone();
            let closure = Closure::<dyn FnMut(JsValue)>::new(move |_ev: JsValue| {
                drag.borrow_mut().dragging = false;
            });
            if window
                .add_event_listener_with_callback("pointerup", closure.as_ref().unchecked_ref())
                .is_ok()
            {
                closure.forget();
            }
        }

        // wheel → 缩放（deltaY<0 放大 ×1.1，>=0 时缩小 ÷1.1），钳 0.5..2.0。
        {
            let st = state.clone();
            let closure = Closure::<dyn FnMut(JsValue)>::new(move |ev: JsValue| {
                // B1：clickEnabled=false 时滚轮缩放也禁用（属交互）。
                if !st.borrow().bridge.click_enabled {
                    return;
                }
                let delta_y = f64_field(&ev, "deltaY");
                let factor = if delta_y < 0.0 { 1.1_f32 } else { 1.0 / 1.1 };
                {
                    let mut st = st.borrow_mut();
                    st.bridge.scale = (st.bridge.scale * factor).clamp(0.5, 2.0);
                }
                // 阻止页面滚动惯性。
                call0(&ev, "preventDefault");
            });
            if window
                .add_event_listener_with_callback("wheel", closure.as_ref().unchecked_ref())
                .is_ok()
            {
                closure.forget();
            }
        }

        // dblclick → 重置 scale / offset
        {
            let st = state.clone();
            let closure = Closure::<dyn FnMut(JsValue)>::new(move |_ev: JsValue| {
                // B1：clickEnabled=false 时双击复位也禁用（属交互）。
                if !st.borrow().bridge.click_enabled {
                    return;
                }
                let mut st = st.borrow_mut();
                st.bridge.scale = 1.0;
                st.bridge.offset_x = 0.0;
                st.bridge.offset_y = 0.0;
            });
            if window
                .add_event_listener_with_callback("dblclick", closure.as_ref().unchecked_ref())
                .is_ok()
            {
                closure.forget();
            }
        }
    }
    fn start_render_loop(state: SharedState) {
        let slot: FrameSlot = Rc::new(RefCell::new(None));
        let slot_for_closure = Rc::clone(&slot);
        // v1：每秒上报一次 fps（复用 rAF 时间戳，不额外起定时器）。
        let fps_window_start = Rc::new(RefCell::new(0.0_f64));
        let fps_frames = Rc::new(RefCell::new(0_u32));
        let start_for_closure = Rc::clone(&fps_window_start);
        let frames_for_closure = Rc::clone(&fps_frames);
        *slot.borrow_mut() = Some(Closure::new(move |timestamp_ms: f64| {
            surface::tick(&slot_for_closure, &state, timestamp_ms);
            let mut start = start_for_closure.borrow_mut();
            let mut frames = frames_for_closure.borrow_mut();
            if *start == 0.0 {
                *start = timestamp_ms;
            }
            *frames += 1;
            let elapsed = timestamp_ms - *start;
            if elapsed >= 1000.0 {
                emit_event(
                    "fps",
                    serde_json::json!({ "value": (*frames as f64) * 1000.0 / elapsed }),
                );
                *frames = 0;
                *start = timestamp_ms;
            }
        }));
        schedule_frame(&slot);
    }

    /// rAF 调度：浏览器每帧回调 [`surface::tick`]。
    pub(crate) fn schedule_frame(slot: &FrameSlot) {
        let Some(window) = web_sys::window() else {
            return;
        };
        let cb = slot
            .borrow()
            .as_ref()
            .expect("frame closure 必须常驻")
            .as_ref()
            .unchecked_ref::<js_sys::Function>()
            .to_owned();
        let _ = window.request_animation_frame(&cb);
    }
}
