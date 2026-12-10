//! 渲染核心：上游 `ModelRenderer` 封装 + 姿态分层栈，与输出目标解耦。
//!
//! [`ModelRendererCore`] 不持有任何目标纹理：一帧可经
//! [`render_to_view`](Self::render_to_view) 渲染到**任意** `wgpu::TextureView`
//! （离屏画布、窗口交换链视图皆可）。姿态更新走
//! [`crate::pose_stack::PoseStack`] 分层（base/idle/input/physics/final_override），
//! 外部输入用 [`set_parameter`](Self::set_parameter) /
//! [`clear_parameter`](Self::clear_parameter)，最高优先级覆盖用
//! [`override_parameter`](Self::override_parameter)。

use std::sync::Arc;

use ayagami_render::{RenderColorspace, RenderOptions};
use glam::f32::Affine2;
use glam::u32::UVec2;

use super::{
    GpuContext, InnerRenderer, RenderError, RenderTier, aspect_fit_transform, layout_transform,
    validate_size,
};
use crate::asset::{
    ParamBinder,
    authored::{Catalog, Target},
    lip_sync,
};
use crate::model::LoadedModel;
use crate::pose_stack::{DirectorBlend, PoseStack};

/// 渲染核心（与输出目标解耦）。
pub struct ModelRendererCore {
    gpu: Arc<GpuContext>,
    renderer: InnerRenderer,
    stack: PoseStack,
    /// 参数绑定层（装载时按新模型 moc3 参数 id 表重建，见 [`Self::load_model`]）：
    /// 写参数入口先把 13 条标准语义名解析成模型实际 id（0.5.0 rc.1）。
    binder: ParamBinder,
    /// 嘴张开的写入名单（装载时按 `Groups[LipSync]` / binder 回落定，见 [`Self::load_model`]）。
    mouth_ids: Vec<String>,
    authored: Arc<Catalog>,
    /// 眨眼的写入名单（装载时按 `Groups[EyeBlink]` / binder 回落定，见 [`Self::load_model`]）。
    eye_ids: Vec<String>,
    /// 逻辑变换（Layout × 整画布；不含视口 aspect 修正）。
    transform: Affine2,
    /// 视口尺寸（mask 与之 1:1；aspect 修正按此计算）。
    viewport: (u32, u32),
    colorspace: RenderColorspace,
}

impl ModelRendererCore {
    /// 在给定共享 GPU 上下文上创建渲染核心（未加载模型）。
    pub fn new(gpu: Arc<GpuContext>) -> Result<Self, RenderError> {
        let renderer = InnerRenderer::new(gpu.device().clone(), gpu.queue().clone())
            .map_err(|e| RenderError::Renderer(e.to_string()))?;
        Ok(Self {
            gpu,
            renderer,
            stack: PoseStack::from_pose_map(Arc::new(ayagami::pose::PoseMap::new())),
            binder: ParamBinder::default(),
            mouth_ids: Vec::new(),
            authored: Arc::default(),
            eye_ids: Vec::new(),
            transform: Affine2::IDENTITY,
            viewport: (1, 1),
            colorspace: RenderColorspace::SRgb,
        })
    }

    /// 按模型贴图最大边推荐的最小渲染档位（0.5.0 rc.6 档位自适应）。
    ///
    /// 贴图最长边 4096 → [`RenderTier::Tier4096`]（普通模型，与默认档一致）；
    /// 4097..8192 → [`RenderTier::Tier8192`]（大肥鱼皮肤 4096×8192 属于这里）；
    /// 8193..16384 → [`RenderTier::Tier16384`]；尺寸未知（非 PNG 头）或超过
    /// 16384 → `None`（调用方自行回退 / 报错）。纯函数，不碰 GPU。
    pub fn required_tier(loaded: &LoadedModel) -> Option<RenderTier> {
        loaded
            .texture_max_dimension()
            .and_then(RenderTier::smallest_covering)
    }

    /// 共享 GPU 上下文。
    pub fn gpu(&self) -> &Arc<GpuContext> {
        &self.gpu
    }

    /// 姿态分层栈（高级用法：直接操作层/观测合成值）。
    pub fn stack(&mut self) -> &mut PoseStack {
        &mut self.stack
    }

    /// 当前参数绑定层（诊断 / 测试用）：标准语义名 → 模型实际 id。
    ///
    /// 未装载模型时为空表（语义名按字面 id 写，与 0.4.x 行为一致）。
    pub fn binder(&self) -> &ParamBinder {
        &self.binder
    }

    /// 当前嘴张开的写入名单（诊断 / 测试用；空 = 该模型没有可写的嘴通道）。
    pub fn mouth_write_ids(&self) -> &[String] {
        &self.mouth_ids
    }

    pub fn authored_catalog(&self) -> &Catalog {
        &self.authored
    }

    pub fn set_authored_frames(&mut self, frames: Vec<crate::pose_stack::ClipFrame>) {
        self.stack.set_authored_frames(frames);
    }

    pub fn supports_authored_target(&self, target: Target, id: &str) -> bool {
        match target {
            Target::Parameter => {
                !lip_sync::writes_mouth(&self.mouth_ids, id)
                    && self.stack.has_authored_target(false, id)
            }
            Target::PartOpacity => self.stack.has_authored_target(true, id),
            Target::Model => {
                id == "EyeBlink"
                    && self
                        .eye_ids
                        .iter()
                        .any(|id| self.supports_authored_target(Target::Parameter, id))
            }
        }
    }

    /// 当前眨眼的写入名单（诊断 / 测试用；空 = 该模型没有可写的眼通道）。
    pub fn eye_blink_write_ids(&self) -> &[String] {
        &self.eye_ids
    }

    /// 向 **input 层**写入参数（模型缺失该参数时返回 `false`）。
    ///
    /// `id` 可以是 13 条标准语义名 / 大写 snake / 模型实际 id：先经装载时的
    /// [`ParamBinder`] 解析成该模型实际 id，解析不到才按字面写（保持 0.4.x
    /// 「缺 id 静默 false」语义）。
    pub fn set_parameter(&mut self, id: &str, value: f32) -> bool {
        if self.binder.is_disabled(id) {
            return false;
        }
        let binder = &self.binder;
        let stack = &mut self.stack;
        stack.set_parameter(binder.resolve(id).unwrap_or(id), value)
    }

    /// 撤销 **input 层**参数（下一帧起不再生效）。
    pub fn clear_parameter(&mut self, id: &str) -> bool {
        if self.binder.is_disabled(id) {
            return false;
        }
        let binder = &self.binder;
        let stack = &mut self.stack;
        stack.clear_parameter(binder.resolve(id).unwrap_or(id))
    }

    pub fn enable_desktop_blink(&mut self) {
        self.stack.enable_blink(&self.eye_ids);
    }

    pub fn set_director_parameter(&mut self, id: &str, value: f32) -> bool {
        let blend = match id {
            "ParamAngleX" | "ParamAngleY" | "ParamAngleZ" => DirectorBlend::Offset(30.0),
            "ParamBodyAngleX" | "ParamBodyAngleY" | "ParamBodyAngleZ" => DirectorBlend::Offset(10.0),
            "ParamEyeLOpen" | "ParamEyeROpen" => DirectorBlend::EyeRatio,
            "ParamMouthForm" | "ParamEyeLSmile" | "ParamEyeRSmile" | "ParamBrowLY" | "ParamBrowRY" => DirectorBlend::Expression,
            _ => return false,
        };
        if self.binder.is_disabled(id) { return false; }
        let id = self.binder.resolve(id).unwrap_or(id);
        if lip_sync::writes_mouth(&self.mouth_ids, id) {
            return false;
        }
        self.stack.set_director_parameter(id, blend, value)
    }

    pub fn read_pose(&self, names: &[&'static str]) -> Vec<(&'static str, f32)> {
        let pose = self.stack.finalize();
        names.iter().filter_map(|name| {
            let id = self.binder.resolve(name).unwrap_or(name);
            pose.get_flattened(&ayagami::pose::Key::param(id)).map(|value| (*name, value))
        }).collect()
    }

    pub fn clear_director_parameter(&mut self, id: &str) -> bool {
        self.stack.clear_director_parameter(self.binder.resolve(id).unwrap_or(id))
    }

    /// 向 **final_override 层**写入最高优先级覆盖。
    ///
    /// 与 [`Self::set_parameter`] 同一套 [`ParamBinder`] 解析：动作预设、三字段
    /// cue、待机微表情全部经本入口，不各自复制解析逻辑。
    pub fn override_parameter(&mut self, id: &str, value: f32) -> bool {
        if self.binder.is_disabled(id) {
            return false;
        }
        let binder = &self.binder;
        let stack = &mut self.stack;
        stack.override_parameter(binder.resolve(id).unwrap_or(id), value)
    }

    /// 撤销 **final_override 层**参数。
    pub fn clear_override_parameter(&mut self, id: &str) -> bool {
        if self.binder.is_disabled(id) {
            return false;
        }
        let binder = &self.binder;
        let stack = &mut self.stack;
        stack.clear_override_parameter(binder.resolve(id).unwrap_or(id))
    }

    /// 按装载时定下的名单写嘴张开值（input 层；返回值一律丢掉）。
    ///
    /// 名单 = [`Self::load_model`] 里 `mouth_write_ids` 的结果（0.5.0 rc.2 优先级）：
    /// `Groups[LipSync].Ids` > binder 把 `ParamMouthOpenY` 解析到的实际 id > 不写。
    /// 名单为空就一笔都不写；多个 id 写同一个值。逐字段借用
    /// （`self.mouth_ids` × `self.stack`），不克隆名单。
    ///
    /// 注：名单来自 model3 `Groups` 时是**模型自带绑定**，不经过 binder /
    /// adapter `disable_channels`（后者只作用于 13 条语义通道）。
    pub fn set_mouth_open(&mut self, value: f32) {
        for id in &self.mouth_ids {
            self.stack.set_lip_parameter(id, value);
        }
    }

    /// 按装载时定下的名单写左右眼开合（input 层；返回值一律丢掉）。
    ///
    /// 名单 = [`Self::load_model`] 里 `eye_blink_write_ids` 的结果（0.5.0 rc.2）：
    /// `Groups[EyeBlink].Ids` > binder 解析出的 `ParamEyeLOpen` / `ParamEyeROpen`
    /// 实际 id > 不写。名单为空就一笔都不写；名单里多个 id 写同一个开合值
    /// （Cubism EyeBlink 组左右同值，不依赖组内顺序）。同 `set_mouth_open`：
    /// 名单来自 model3 `Groups` 时不经过 adapter `disable_channels`。
    pub fn set_eye_open(&mut self, value: f32) {
        for id in &self.eye_ids {
            self.stack.set_parameter(id, value);
        }
    }

    /// 待机开关（默认 `true`）：转发给 [`PoseStack::set_idle_enabled`]。
    /// false 时 idle 层停写呼吸正弦与 `ParamAngleZ` 的 ±3° 摆头。
    pub fn set_idle_enabled(&mut self, enabled: bool) {
        self.stack.set_idle_enabled(enabled);
    }

    /// 加载绑定的 [`LoadedModel`]（纹理/物理取自同一包——错配在类型层面不可能）。
    ///
    /// 变换 = Layout 构图框 × 整画布映射（逻辑变换，aspect 修正渲染时叠加）；
    /// 初始姿态为分层栈的合成值（含物理 settle 结果）。
    pub fn load_model(&mut self, loaded: &LoadedModel) -> Result<(), RenderError> {
        let texture_bytes = loaded.package().texture_bytes();
        let texrefs: Vec<&[u8]> = texture_bytes.iter().map(Vec::as_slice).collect();
        self.renderer
            .load_model(loaded.handle().shared(), &texrefs)
            .map_err(|e| RenderError::Renderer(e.to_string()))?;

        // 换模型会整份替换姿态栈——新栈缺省 `idle_enabled = true`。把旧栈的
        // 待机开关抄过去，否则「待机小动作」关闭会被重新开模型（`/render` ready
        // 后异步 load-model / 换模型）悄悄拨回开，表现为眨眼停着、头的 ±3° 又回来。
        let idle_enabled = self.stack.idle_enabled();
        self.stack = PoseStack::from_loaded_model(loaded).map_err(RenderError::from)?;
        self.stack.set_idle_enabled(idle_enabled);
        self.transform = layout_transform(loaded);

        // 0.5.0 rc.1：按新模型 moc3 参数 id 表重建绑定层，并让空闲层的呼吸 / 摆头
        // 改走该模型实际 id（大写 `PARAM_*` 旧样本由此恢复呼吸与摆头）。
        // 0.5.0 rc.3：绑定合成带上包内可选 adapter（13 语义名显式覆盖 /
        // disable_channels）；缺文件 / 坏 JSON 时 adapter 为空，行为与 rc.2 一致。
        let binder = loaded
            .package()
            .param_adapter()
            .bind(loaded.handle().parameter_ids());
        self.stack.bind_idle_params(&binder);

        // 确定性初始姿态：先同步一次合成结果（含物理 settle 输出）。
        let initial = self.stack.finalize();
        self.renderer.driver().apply_pose(&initial);

        // 口型 / 眨眼写入名单只在**装载成功路径末尾**写（0.5.0 rc.2 优先级）：
        // `Groups` 名单 > binder 解析出的实际 id > 不写。首次装载与成功换模共用
        // `load_model`，于是第一张皮（bai）也有名单；换模失败时新 core 被丢掉，
        // 旧 core 的名单 / binder 一个字段都没被碰过。
        let manifest = loaded.package().manifest();
        self.mouth_ids = crate::asset::lip_sync::mouth_write_ids(
            &manifest.lip_sync_ids,
            binder.resolve(crate::asset::lip_sync::MOUTH_OPEN_PARAM),
        );
        self.eye_ids = crate::asset::lip_sync::eye_blink_write_ids(
            loaded.package().eye_blink_ids(),
            binder.resolve(crate::asset::lip_sync::EYE_L_OPEN_PARAM),
            binder.resolve(crate::asset::lip_sync::EYE_R_OPEN_PARAM),
        );
        self.stack
            .bind_authored_groups(&self.eye_ids, &self.mouth_ids);
        self.authored = Arc::clone(loaded.package().authored());
        self.binder = binder;
        Ok(())
    }

    /// 在**同一个** [`GpuContext`] 上装载一份**新的**渲染核心并返回（0.3.6 热换修法 B）。
    ///
    /// # 为什么需要它
    ///
    /// 上游 `ModelRenderer::load_model` 是「在**已装模型的 renderer 上原地换**」：
    /// 新模型的纹理 / 缓冲与旧模型共用同一份 renderer 状态。它一旦中途失败，
    /// renderer 已经换了一半，旧实现只能再 `load_model` 一次旧模型「回滚」——
    /// 而那是对**同一个 renderer 的第二次 load**（0.3.5 热换 panic 的栈顶正落在
    /// 这条路径调用的 `create_buffer_init` 上）。
    ///
    /// 本方法把热换改成：**新核心从零装载 → 成功才由调用方 `*core = fresh` 原子
    /// 替换**。于是失败时旧核心一个字段都没被碰过，也不需要「回滚第二次 load」。
    ///
    /// # 复制哪些状态（只复制**外部**状态，不复制模型状态）
    ///
    /// - 视口：画布尺寸属于宿主，不属于模型；
    /// - 待机开关：用户的「待机小动作」设置；`load_model` 会按新模型重建姿态栈，
    ///   不抄过去会被静默拨回开；
    /// - colorspace：输出约定，与模型无关。
    ///
    /// 逻辑变换与姿态栈**不复制**：`load_model` 按新模型重建，调用方随后用返回值的
    /// [`transform`](Self::transform) 更新自己的 layout 基准。
    pub fn load_fresh(&self, loaded: &LoadedModel) -> Result<Self, RenderError> {
        let mut fresh = Self::new(self.gpu.clone())?;
        fresh.viewport = self.viewport;
        fresh.colorspace = self.colorspace;
        let idle_enabled = self.stack.idle_enabled();
        fresh.load_model(loaded)?;
        fresh.stack.set_idle_enabled(idle_enabled);
        Ok(fresh)
    }

    /// 推进一个固定 dt 步：重算 idle → 物理步进 → 合成最终姿态并驱动渲染器。
    ///
    /// `dt` 必须有限且 > 0（推荐 [`super::FIXED_DT_60HZ`]），否则返回
    /// [`RenderError::InvalidDt`] 且状态不变。
    pub fn update(&mut self, dt: f32) -> Result<(), RenderError> {
        self.stack.update(dt)?;
        let final_pose = self.stack.finalize();
        self.renderer.driver().set_pose(&final_pose);
        Ok(())
    }

    /// 视口尺寸 `(width, height)`。
    pub fn viewport(&self) -> (u32, u32) {
        self.viewport
    }

    /// 更新视口尺寸（mask 与 aspect 修正随之变化）。宽高必须 > 0。
    pub fn set_viewport(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        validate_size(width, height)?;
        self.viewport = (width, height);
        Ok(())
    }

    /// 逻辑变换（Layout × 整画布，不含 aspect 修正）。
    pub fn transform(&self) -> Affine2 {
        self.transform
    }

    /// 覆盖逻辑变换（默认由 [`Self::load_model`] 从 model3 `Layout` 推得）。
    pub fn set_transform(&mut self, transform: Affine2) {
        self.transform = transform;
    }

    /// 编码当前状态的一帧并提交到队列，**不等待 GPU 完成**——返回本帧的
    /// [`wgpu::SubmissionIndex`]，调用方可借此精确等待自己的提交。
    ///
    /// 视图尺寸应与视口一致（mask 与出图 1:1）；实际使用的变换 =
    /// **矩形视口等比适配**（[`aspect_fit_transform`]）× 逻辑变换，
    /// 非正方形视口不拉伸。
    ///
    /// 实时路径（桌面交换链 / WASM `rAF`）应只调用本方法，避免 CPU 阻塞
    /// 等待 GPU；离屏读回等需要"帧已完成"语义的场景使用阻塞包装
    /// [`render_to_view`](Self::render_to_view)。
    pub fn render_to_view_submit(
        &mut self,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
    ) -> Result<wgpu::SubmissionIndex, RenderError> {
        // 兼容入口：历史行为 = 清成全透明（离屏读回 / 桌面壳依赖它）。
        self.render_to_view_submit_with_load(
            view,
            format,
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
        )
    }

    /// 与 [`render_to_view_submit`](Self::render_to_view_submit) 同一条路径，
    /// 但由调用方决定色附着的 **load op**。
    ///
    /// # 谁需要它（2026-09-14 rc.5，舞台背景进 framebuffer）
    ///
    /// Web 端 WebGPU surface 只能以 `Opaque` 合成（wgpu 29 的
    /// `get_capabilities` 只报 `CompositeAlphaMode::Opaque`），所以渲染面必须
    /// **自己把舞台底色与背景图填进 framebuffer**：先用 `LoadOp::Clear(<stageColor>)`
    /// 跑一条背景预通道，再用 `LoadOp::Load` 调本方法只叠模型——否则这次 clear
    /// 会把背景整块擦掉。
    ///
    /// 默认入口仍清成透明，所以离屏读回与桌面壳的语义**一字未变**。
    pub fn render_to_view_submit_with_load(
        &mut self,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        load: wgpu::LoadOp<wgpu::Color>,
    ) -> Result<wgpu::SubmissionIndex, RenderError> {
        let options = RenderOptions {
            transform: aspect_fit_transform(self.viewport.0, self.viewport.1) * self.transform,
            mask_dimensions: UVec2::new(self.viewport.0, self.viewport.1),
            colorspace: self.colorspace,
        };
        let mut encoder =
            self.gpu
                .device()
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("l2d core frame encoder"),
                });
        self.renderer.prepare(&mut encoder, &options);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("l2d core pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            self.renderer.render(&mut pass, format);
        }
        Ok(self.gpu.queue().submit(Some(encoder.finish())))
    }

    /// 阻塞包装：编码 + 提交 + **仅等待本帧的 submission 完成**。
    ///
    /// 内部调用 [`render_to_view_submit`](Self::render_to_view_submit)，
    /// 然后 `device.poll(Wait { submission_index: Some(index), timeout: None })`——
    /// 只精确等待自己刚提交的那一帧，**不再用无索引 `wait_indefinitely()`
    /// 等待调用时"最新全部工作"**，避免与同 device 上其它路径抢锁。
    ///
    /// 离屏读回与确定性测试继续使用本版本；实时路径必须改调 submit 版本。
    pub fn render_to_view(
        &mut self,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
    ) -> Result<(), RenderError> {
        let index = self.render_to_view_submit(view, format)?;
        self.gpu
            .device()
            .poll(wgpu::PollType::Wait {
                submission_index: Some(index),
                timeout: None,
            })
            .map_err(|e| RenderError::Poll(format!("frame wait failed: {e}")))?;
        Ok(())
    }
}

impl std::fmt::Debug for ModelRendererCore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelRendererCore")
            .field("gpu", &self.gpu)
            .field("viewport", &self.viewport)
            .finish_non_exhaustive()
    }
}
