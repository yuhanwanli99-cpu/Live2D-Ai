//! 离屏便利层：共享 GPU 上下文 + 渲染核心 + 目标纹理的一步到位封装。
//!
//! [`OffscreenRenderer`] 只是把常用路径（建画布 → 加载 → 固定 dt 更新 →
//! 出帧/PNG 落盘）串起来；需要嵌入现有 wgpu 应用、渲染到窗口视图或
//! 多画布共享设备时，直接用 [`GpuContext`] + [`ModelRendererCore`]。
//!
//! 尺寸纪律：创建与 [`resize`](Self::resize) 都拒绝 0 尺寸
//! （[`RenderError::InvalidSize`]）；resize 重建目标纹理并同步渲染核心视口。

use std::sync::Arc;
use std::time::{Duration, Instant};

use ayagami_render::texture::Texture;
use glam::u32::UVec2;

use super::premultiplied_readback::PremultipliedReadback;
use super::readback::RgbaReadback;
use super::{GpuContext, ModelRendererCore, RenderError, RenderTier, RgbaFrame, validate_size};
use crate::model::LoadedModel;

/// headless 离屏渲染器（便利层）。
pub struct OffscreenRenderer {
    gpu: Arc<GpuContext>,
    core: ModelRendererCore,
    target: Texture,
    readback: Option<RgbaReadback>,
    premultiplied_readback: Option<PremultipliedReadback>,
    width: u32,
    height: u32,
}

impl OffscreenRenderer {
    /// 创建指定尺寸的 headless 离屏画布（自建共享 GPU 上下文）。
    ///
    /// 宽高必须 > 0。尝试 Vulkan → GL → 全部后端；容器/无显卡环境通常
    /// 落到软件光栅（功能验证有效，性能不代表真机）。
    pub fn new(width: u32, height: u32) -> Result<Self, RenderError> {
        // ModelRendererCore 的共享上下文签名要求 Arc；native 下 GpuContext 为
        // Send+Sync。wasm32 下 wgpu web 后端类型非 Send（本路径为 headless 专用，
        // 不跨线程），clippy 在该目标下会提示——按行豁免。
        #[allow(clippy::arc_with_non_send_sync)]
        let gpu = Arc::new(GpuContext::headless()?);
        Self::with_gpu_context(gpu, width, height)
    }

    /// 创建指定档位的 headless 离屏画布（**显式覆盖**档位；0.5.0 rc.6）。
    ///
    /// 与 [`Self::new`] 相同，只是把 native 设备的 `max_texture_dimension_2d`
    /// 设为 `tier.required_max_texture_dimension()`。默认档仍是 4096——
    /// 本方法只提供显式选择，不改任何默认语义。
    pub fn new_with_tier(width: u32, height: u32, tier: RenderTier) -> Result<Self, RenderError> {
        #[allow(clippy::arc_with_non_send_sync)]
        let gpu = Arc::new(GpuContext::headless_with_tier(tier)?);
        Self::with_gpu_context(gpu, width, height)
    }

    /// 按模型贴图最大边**自动选最小够用档**并装载模型（0.5.0 rc.6）。
    ///
    /// 规则（[ModelRendererCore::required_tier]）：
    ///
    /// - 贴图最长边 ≤4096 → [`RenderTier::Tier4096`]（与默认档一致，普通模型零变化）；
    /// - 4097..8192 → [`RenderTier::Tier8192`]（大肥鱼皮肤 4096×8192 属于这里）；
    /// - 8193..16384 → [`RenderTier::Tier16384`]；
    /// - 最长边 >16384 → [`RenderError::TextureDimensionUnsupported`]（可读错误）；
    /// - 尺寸未知（非 PNG 头）→ 回退 [`RenderTier::DEFAULT`]，显式覆盖仍可用
    ///   [`Self::new_with_tier`] / [`Self::with_gpu_context`]。
    ///
    /// **不做 16384 默认**：只有模型真的需要且不超过最高档时才用到高档。
    pub fn new_for_model(
        width: u32,
        height: u32,
        loaded: &LoadedModel,
    ) -> Result<Self, RenderError> {
        let tier = match ModelRendererCore::required_tier(loaded) {
            Some(tier) => tier,
            None => {
                if let Some(max_edge) = loaded.texture_max_dimension() {
                    return Err(RenderError::TextureDimensionUnsupported { max_edge });
                }
                RenderTier::DEFAULT
            }
        };
        let mut renderer = Self::new_with_tier(width, height, tier)?;
        renderer.load_model(loaded)?;
        Ok(renderer)
    }

    /// 用**已有**共享 GPU 上下文创建离屏画布（宽高必须 > 0）。
    pub fn with_gpu_context(
        gpu: Arc<GpuContext>,
        width: u32,
        height: u32,
    ) -> Result<Self, RenderError> {
        validate_size(width, height)?;
        let target = create_target(&gpu, width, height);
        let mut core = ModelRendererCore::new(Arc::clone(&gpu))?;
        core.set_viewport(width, height)?;
        Ok(Self {
            gpu,
            core,
            target,
            readback: None,
            premultiplied_readback: None,
            width,
            height,
        })
    }

    /// 共享 GPU 上下文。
    pub fn gpu_context(&self) -> &Arc<GpuContext> {
        &self.gpu
    }

    /// 实际选中的 GPU adapter 描述（观测用）。
    pub fn gpu_adapter(&self) -> &str {
        self.gpu.adapter_label()
    }

    /// 画布尺寸 `(width, height)`。
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 渲染核心（高级用法：render_to_view / 直接操作姿态栈等）。
    pub fn core(&mut self) -> &mut ModelRendererCore {
        &mut self.core
    }

    /// 调整画布尺寸（宽高必须 > 0）：重建目标纹理并同步核心视口。
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        validate_size(width, height)?;
        if width == self.width && height == self.height {
            return Ok(());
        }
        self.target = create_target(&self.gpu, width, height);
        self.readback = None;
        self.premultiplied_readback = None;
        self.core.set_viewport(width, height)?;
        self.width = width;
        self.height = height;
        Ok(())
    }

    /// 加载绑定的 [`LoadedModel`]（纹理/物理取自同一包——错配在类型层面不可能）。
    ///
    /// 物理描述取自包内 physics3.json（无该文件的模型自动跳过物理，
    /// 仅保留 idle 驱动）。
    pub fn load_model(&mut self, loaded: &LoadedModel) -> Result<(), RenderError> {
        self.core.load_model(loaded)
    }

    /// 推进一个固定 dt 步：idle 正弦驱动 → 物理步进 → 合成最终姿态。
    ///
    /// `dt` 建议 [`FIXED_DT_60HZ`](super::FIXED_DT_60HZ)；非法 dt
    /// （非有限 / <= 0）返回 [`RenderError::InvalidDt`] 且状态不变。
    pub fn update(&mut self, dt: f32) -> Result<(), RenderError> {
        self.core.update(dt)
    }

    /// 渲染一帧并阻塞读回为直通 alpha 的 RGBA8 图像。
    ///
    /// 读回语义见模块文档（诚实命名阻塞：无伪造超时预算）。
    pub fn render_frame(&mut self) -> Result<RgbaFrame, RenderError> {
        let mut pixels = Vec::with_capacity(self.width as usize * self.height as usize * 4);
        self.append_frame_rgba(&mut pixels)?;
        Ok(RgbaFrame {
            width: self.width,
            height: self.height,
            pixels,
        })
    }

    /// Render and append a tightly packed straight-alpha RGBA8 frame.
    /// The caller may prepend a transport header before calling this method.
    pub fn append_frame_rgba(&mut self, out: &mut Vec<u8>) -> Result<(), RenderError> {
        self.core
            .render_to_view_submit(&self.target.view, self.target.texture.format())?;
        self.readback
            .get_or_insert_with(|| RgbaReadback::new(&self.gpu, &self.target))
            .append(&self.gpu, out)
    }

    /// 提交预乘 alpha 的帧。两个读回缓冲都在用时直接返回 false。
    pub fn submit_premultiplied_frame(&mut self, generation: u32) -> Result<bool, RenderError> {
        let readback = self.premultiplied_readback.get_or_insert_with(|| {
            PremultipliedReadback::new(&self.gpu, self.target.texture.size())
        });
        if !readback.has_space() {
            return Ok(false);
        }
        self.core
            .render_to_view_submit(&self.target.view, self.target.texture.format())?;
        readback.submit(&self.gpu, &self.target.texture, Instant::now(), generation);
        Ok(true)
    }

    /// 是否还要轮询本视口的读回缓冲。
    pub fn has_pending_premultiplied_frames(&self) -> bool {
        self.premultiplied_readback
            .as_ref()
            .is_some_and(PremultipliedReadback::has_pending)
    }

    /// 非阻塞读取最近完成的预乘帧。回调收到像素、有效行宽、GPU 行宽、用时及视口代数。
    /// 返回本次跳过的旧帧数。调整视口会丢弃调整前的所有读回缓冲。
    pub fn take_latest_premultiplied_frame(
        &mut self,
        consume: impl FnOnce(&[u8], usize, usize, Duration, u32),
    ) -> Result<u32, RenderError> {
        match &mut self.premultiplied_readback {
            Some(readback) => readback.take_latest(&self.gpu, consume),
            None => Ok(0),
        }
    }
}

/// 创建离屏目标纹理（`Rgba8Unorm`、单 mip、mask 与出图 1:1 的用法约定）。
fn create_target(gpu: &GpuContext, width: u32, height: u32) -> Texture {
    Texture::new(
        gpu.device(),
        UVec2::new(width, height),
        wgpu::TextureFormat::Rgba8Unorm,
        Some(1),
        Some("l2d offscreen target"),
    )
}

impl std::fmt::Debug for OffscreenRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OffscreenRenderer")
            .field("adapter", &self.gpu.adapter_label())
            .field("size", &(self.width, self.height))
            .finish_non_exhaustive()
    }
}
