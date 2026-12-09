use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use super::{GpuContext, RenderError};

const BUFFER_COUNT: usize = 2;

struct PendingFrame {
    staging: wgpu::Buffer,
    completion: Receiver<Result<(), wgpu::BufferAsyncError>>,
    started: Instant,
    generation: u32,
}

/// 复用两个 staging buffer，GPU 忙时跳过提交；发布时只取已完成的最新帧。
pub(super) struct PremultipliedReadback {
    available: Vec<wgpu::Buffer>,
    pending: VecDeque<PendingFrame>,
    stride: u32,
    padded_stride: u32,
}

impl PremultipliedReadback {
    pub(super) fn new(gpu: &GpuContext, size: wgpu::Extent3d) -> Self {
        let stride = size.width * 4;
        let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_stride = stride.div_ceil(alignment) * alignment;
        let available = (0..BUFFER_COUNT)
            .map(|_| {
                gpu.device().create_buffer(&wgpu::BufferDescriptor {
                    label: Some("l2d premultiplied RGBA staging"),
                    size: u64::from(padded_stride) * u64::from(size.height),
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                })
            })
            .collect();
        Self {
            available,
            pending: VecDeque::with_capacity(BUFFER_COUNT),
            stride,
            padded_stride,
        }
    }

    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) fn has_space(&self) -> bool {
        !self.available.is_empty()
    }

    pub(super) fn submit(
        &mut self,
        gpu: &GpuContext,
        texture: &wgpu::Texture,
        started: Instant,
        generation: u32,
    ) {
        let staging = self.available.pop().expect("调用前检查可用缓冲");
        let mut encoder = gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("l2d premultiplied readback copy"),
            });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_stride),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        gpu.queue().submit([encoder.finish()]);
        let (send, completion) = mpsc::channel();
        staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = send.send(result);
            });
        self.pending.push_back(PendingFrame {
            staging,
            completion,
            started,
            generation,
        });
    }

    /// 返回本次轮询跳过的旧帧数。访问像素时仍保留 GPU 的行填充。
    pub(super) fn take_latest(
        &mut self,
        gpu: &GpuContext,
        consume: impl FnOnce(&[u8], usize, usize, Duration, u32),
    ) -> Result<u32, RenderError> {
        if self.pending.is_empty() {
            return Ok(0);
        }
        gpu.device()
            .poll(wgpu::PollType::Poll)
            .map_err(|err| RenderError::Poll(format!("readback poll failed: {err}")))?;
        let mut latest: Option<PendingFrame> = None;
        let mut skipped = 0;
        while let Some(frame) = self.pending.front() {
            match frame.completion.try_recv() {
                Ok(Ok(())) => {
                    if let Some(old) = latest.replace(self.pending.pop_front().unwrap()) {
                        self.recycle(old);
                        skipped += 1;
                    }
                }
                Ok(Err(err)) => {
                    return Err(RenderError::Poll(format!("readback map failed: {err}")));
                }
                Err(TryRecvError::Disconnected) => return Err(RenderError::ReadbackClosed),
                Err(TryRecvError::Empty) => break,
            }
        }
        if let Some(frame) = latest {
            let mapped = frame.staging.slice(..).get_mapped_range();
            consume(
                &mapped,
                self.stride as usize,
                self.padded_stride as usize,
                frame.started.elapsed(),
                frame.generation,
            );
            drop(mapped);
            self.recycle(frame);
        }
        Ok(skipped)
    }

    fn recycle(&mut self, frame: PendingFrame) {
        frame.staging.unmap();
        self.available.push(frame.staging);
    }
}
