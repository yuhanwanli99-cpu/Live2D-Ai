use ayagami_render::texture::Texture;

use super::{GpuContext, RenderError};

const SHADER: &str = r#"
@vertex
fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

@group(0) @binding(0) var source: texture_2d<f32>;

@fragment
fn fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let px = textureLoad(source, vec2<i32>(position.xy), 0);
    if px.a <= 0.0 {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(min(px.rgb, vec3<f32>(px.a)) / px.a, px.a);
}
"#;

/// GPU resources shared across readbacks for a single offscreen target.
pub(super) struct RgbaReadback {
    pipeline: wgpu::RenderPipeline,
    source: wgpu::BindGroup,
    straight: wgpu::Texture,
    straight_view: wgpu::TextureView,
    staging: wgpu::Buffer,
    padded_stride: u32,
}

impl RgbaReadback {
    pub(super) fn new(gpu: &GpuContext, target: &Texture) -> Self {
        let device = gpu.device();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("l2d straight RGBA shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("l2d straight RGBA"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let source = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("l2d RGBA source"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&target.view),
            }],
        });
        let size = target.texture.size();
        let straight = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("l2d straight RGBA texture"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let straight_view = straight.create_view(&wgpu::TextureViewDescriptor::default());
        let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_stride = (size.width * 4).div_ceil(alignment) * alignment;
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("l2d RGBA readback buffer"),
            size: u64::from(padded_stride) * u64::from(size.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self {
            pipeline,
            source,
            straight,
            straight_view,
            staging,
            padded_stride,
        }
    }

    /// Append rows directly from the staging buffer into the caller's output,
    /// excluding any padding required by GPU texture copies.
    pub(super) fn append(&self, gpu: &GpuContext, out: &mut Vec<u8>) -> Result<(), RenderError> {
        let mut encoder = gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("l2d RGBA readback encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.straight_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.source, &[]);
            pass.draw(0..3, 0..1);
        }
        let size = self.straight.size();
        encoder.copy_texture_to_buffer(
            self.straight.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_stride),
                    rows_per_image: None,
                },
            },
            size,
        );
        let submission = gpu.queue().submit([encoder.finish()]);
        let slice = self.staging.slice(..);
        let (send, receive) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |mapped| {
            let _ = send.send(mapped);
        });
        gpu.device()
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: None,
            })
            .map_err(|err| RenderError::Poll(format!("readback wait failed: {err}")))?;
        receive
            .recv()
            .map_err(|_| RenderError::ReadbackClosed)?
            .map_err(|err| RenderError::Poll(format!("readback map failed: {err}")))?;

        let stride = size.width as usize * 4;
        let mapped = slice.get_mapped_range();
        if stride == self.padded_stride as usize {
            out.extend_from_slice(&mapped);
        } else {
            for row in mapped.chunks_exact(self.padded_stride as usize) {
                out.extend_from_slice(&row[..stride]);
            }
        }
        drop(mapped);
        self.staging.unmap();
        Ok(())
    }
}
