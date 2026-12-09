//! Windows 映射句柄和跨进程原子槽位。系统调用与映射指针限于本文件。
#![allow(unsafe_code)]

use std::io;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

#[cfg(windows)]
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, INVALID_HANDLE_VALUE, SetLastError,
};
#[cfg(windows)]
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE,
    UnmapViewOfFile,
};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};

#[cfg(windows)]
const MAGIC: u32 = 0x5344_324c;
#[cfg(windows)]
const VERSION: u32 = 1;
const HEADER: usize = 64;
const SLOT_COUNT: u32 = 3;
const PIXELS: usize = HEADER * (1 + SLOT_COUNT as usize);
pub(super) const CAPACITY: usize = 1920 * 1080 * 4;
#[cfg(windows)]
const MAPPING_LEN: usize = PIXELS + SLOT_COUNT as usize * CAPACITY;
const LATEST: usize = 8;
const FPS: usize = 16;
const DROPPED: usize = 20;
const NO_FRAME: u32 = u32::MAX;

const FREE: u32 = 0;
const WRITING: u32 = 1;
const READY: u32 = 2;

pub(super) struct Frame<'a> {
    pub seq: u32,
    pub width: u32,
    pub height: u32,
    pub model_generation: u32,
    pub viewport_generation: u32,
    pub readback: Duration,
    pub pixels: &'a [u8],
    pub stride: usize,
    pub padded_stride: usize,
}

pub(super) struct Surface {
    base: NonNull<u8>,
    #[cfg(windows)]
    handle: HANDLE,
    #[cfg(windows)]
    frame_event: HANDLE,
    pub name: String,
}

// 由 RenderHub 的锁保护写入，跨进程的槽位所有权由共享原子字段控制。
unsafe impl Send for Surface {}

impl Surface {
    #[cfg(windows)]
    pub(super) fn new(port: u16) -> io::Result<Self> {
        use std::sync::atomic::AtomicU64;
        use std::time::{SystemTime, UNIX_EPOCH};

        static NEXT: AtomicU64 = AtomicU64::new(0);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let counter = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!(
            "Local\\Live2DAi-{port}-{}-{now:x}-{counter:x}",
            std::process::id()
        );
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // Windows 调用读取终止于 0 的映射名，长度是映射所需字节数。
        let handle = unsafe {
            SetLastError(0);
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                MAPPING_LEN as u32,
                wide.as_ptr(),
            )
        };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // 同名对象不是本次创建，不能覆盖其正在使用的槽位。
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe { CloseHandle(handle) };
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "共享画面名称已存在",
            ));
        }
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_WRITE, 0, 0, MAPPING_LEN) };
        let Some(base) = NonNull::new(view.Value.cast()) else {
            let error = io::Error::last_os_error();
            unsafe { CloseHandle(handle) };
            return Err(error);
        };
        let event_name: Vec<u16> = format!("{name}.frame")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // FALSE/FALSE 表示自动复位且初始未触发。
        let frame_event = unsafe {
            SetLastError(0);
            CreateEventW(std::ptr::null(), 0, 0, event_name.as_ptr())
        };
        let event_status = unsafe { GetLastError() };
        if frame_event.is_null() || event_status == ERROR_ALREADY_EXISTS {
            // 同名事件不属于本次映射，拒绝将画面通知发给旧读端。
            unsafe {
                if !frame_event.is_null() {
                    CloseHandle(frame_event);
                }
                UnmapViewOfFile(view);
                CloseHandle(handle);
            }
            return Err(io::Error::from_raw_os_error(event_status as i32));
        }
        let surface = Self {
            base,
            handle,
            frame_event,
            name,
        };
        // 新的页面文件映射由 Windows 清零；公布 magic 前令 latest 表示尚无帧。
        surface.word(4).store(VERSION, Ordering::Relaxed);
        surface.word(LATEST).store(NO_FRAME, Ordering::Relaxed);
        surface.word(12).store(CAPACITY as u32, Ordering::Relaxed);
        surface.word(0).store(MAGIC, Ordering::Release);
        Ok(surface)
    }

    #[cfg(not(windows))]
    pub(super) fn new(_port: u16) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "共享画面只支持 Windows",
        ))
    }

    fn word(&self, offset: usize) -> &AtomicU32 {
        // 字段以 4 字节对齐，映射存活期间仅用原子方式访问这些字段。
        unsafe { AtomicU32::from_ptr(self.base.as_ptr().add(offset).cast()) }
    }

    pub(super) fn invalidate(&self) {
        self.word(LATEST).store(NO_FRAME, Ordering::Release);
        self.word(FPS).store(0, Ordering::Relaxed);
    }

    pub(super) fn set_fps(&self, fps_times_100: u32) {
        self.word(FPS).store(fps_times_100, Ordering::Relaxed);
    }

    pub(super) fn record_dropped(&self, count: u32) {
        self.word(DROPPED).fetch_add(count, Ordering::Relaxed);
    }

    pub(super) fn publish(&self, frame: &Frame<'_>) -> bool {
        let height = frame.height as usize;
        if frame.stride != frame.width as usize * 4
            || frame.stride > frame.padded_stride
            || frame.stride * height > CAPACITY
            || frame.pixels.len() != frame.padded_stride * height
        {
            return false;
        }
        let latest = self.word(LATEST).load(Ordering::Relaxed);
        let Some(slot) = (0..SLOT_COUNT).filter(|slot| *slot != latest).find(|slot| {
            let word = self.word(HEADER * (1 + *slot as usize));
            let state = word.load(Ordering::Relaxed);
            matches!(state, FREE | READY)
                && word
                    .compare_exchange(state, WRITING, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
        }) else {
            return false;
        };

        let copy_started = Instant::now();
        let pixel_offset = PIXELS + slot as usize * CAPACITY;
        // 独占 WRITING 槽位；源是本进程的 GPU 读回映射，和目标不重叠。
        unsafe {
            let pixels = self.base.as_ptr().add(pixel_offset);
            if frame.stride == frame.padded_stride {
                std::ptr::copy_nonoverlapping(frame.pixels.as_ptr(), pixels, frame.pixels.len());
            } else {
                for (row, input) in frame.pixels.chunks_exact(frame.padded_stride).enumerate() {
                    std::ptr::copy_nonoverlapping(
                        input.as_ptr(),
                        pixels.add(row * frame.stride),
                        frame.stride,
                    );
                }
            }
        }

        let header = HEADER * (1 + slot as usize);
        let fields = [
            frame.seq,
            frame.width,
            frame.height,
            frame.model_generation,
            frame.viewport_generation,
            micros(frame.readback),
            micros(copy_started.elapsed()),
        ];
        for (index, value) in fields.into_iter().enumerate() {
            self.word(header + (index + 1) * 4)
                .store(value, Ordering::Relaxed);
        }
        self.word(header).store(READY, Ordering::Release);
        self.word(LATEST).store(slot, Ordering::Release);
        #[cfg(windows)]
        unsafe {
            SetEvent(self.frame_event)
        };
        true
    }
}

#[cfg(windows)]
impl Drop for Surface {
    fn drop(&mut self) {
        self.invalidate();
        // 先撤销本进程的视图，再关闭映射句柄。
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.base.as_ptr().cast(),
            });
            CloseHandle(self.frame_event);
            CloseHandle(self.handle);
        }
    }
}

fn micros(duration: Duration) -> u32 {
    duration.as_micros().min(u128::from(u32::MAX)) as u32
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    #[test]
    fn publishes_tight_rgba_and_does_not_reuse_slots_held_by_readers() {
        let surface = Surface::new(18080).unwrap();
        let another = Surface::new(18080).unwrap();
        assert_ne!(surface.name, another.name);
        assert!(surface.name.starts_with(r"Local\Live2DAi-18080-"));
        assert_eq!(surface.word(0).load(Ordering::Acquire), MAGIC);
        assert_eq!(surface.word(4).load(Ordering::Relaxed), VERSION);
        assert_eq!(surface.word(12).load(Ordering::Relaxed), 8294400);
        assert_eq!(surface.word(LATEST).load(Ordering::Acquire), NO_FRAME);

        let mut frame = Frame {
            seq: 1,
            width: 1,
            height: 2,
            model_generation: 4,
            viewport_generation: 5,
            readback: Duration::from_micros(123),
            pixels: &[5, 10, 15, 20, 0, 0, 0, 0, 1, 3, 5, 7, 0, 0, 0, 0],
            stride: 4,
            padded_stride: 8,
        };
        for expected_slot in 0..SLOT_COUNT {
            assert!(surface.publish(&frame));
            assert_eq!(
                unsafe { WaitForSingleObject(surface.frame_event, 0) },
                WAIT_OBJECT_0
            );
            assert_eq!(
                unsafe { WaitForSingleObject(surface.frame_event, 0) },
                WAIT_TIMEOUT
            );
            let slot = surface.word(LATEST).load(Ordering::Acquire);
            assert_eq!(slot, expected_slot);
            let header = HEADER * (1 + slot as usize);
            assert_eq!(
                surface.word(header).compare_exchange(
                    READY,
                    3,
                    Ordering::Acquire,
                    Ordering::Relaxed
                ),
                Ok(READY)
            );
            assert_eq!(surface.word(header + 4).load(Ordering::Relaxed), frame.seq);
            assert_eq!(surface.word(header + 16).load(Ordering::Relaxed), 4);
            assert_eq!(surface.word(header + 20).load(Ordering::Relaxed), 5);
            assert_eq!(surface.word(header + 24).load(Ordering::Relaxed), 123);
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    surface.base.as_ptr().add(PIXELS + slot as usize * CAPACITY),
                    8,
                )
            };
            assert_eq!(bytes, [5, 10, 15, 20, 1, 3, 5, 7]);
            frame.seq += 1;
        }
        assert!(!surface.publish(&frame));
        surface.word(3 * HEADER).store(READY, Ordering::Release);
        assert!(!surface.publish(&frame)); // 最新槽仍不能写入。
        surface.word(HEADER).store(READY, Ordering::Release);
        assert!(surface.publish(&frame));
        surface.set_fps(5980);
        surface.record_dropped(2);
        assert_eq!(surface.word(FPS).load(Ordering::Relaxed), 5980);
        assert_eq!(surface.word(DROPPED).load(Ordering::Relaxed), 2);
        surface.invalidate();
        assert_eq!(surface.word(LATEST).load(Ordering::Acquire), NO_FRAME);
    }
}
