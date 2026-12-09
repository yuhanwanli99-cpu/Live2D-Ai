//! Session output level controls, shared with the realtime device callback.

use std::sync::atomic::{AtomicU32, Ordering};

const VOLUME_MASK: u32 = 0xff;
const MUTED: u32 = 1 << 8;
const FORCED_MUTED: u32 = 1 << 9;
const AVAILABLE: u32 = 1 << 10;

#[derive(Debug)]
pub(crate) struct NativeVolume(AtomicU32);

#[derive(serde::Serialize)]
pub(crate) struct OutputLevel {
    pub(crate) available: bool,
    pub(crate) volume_percent: u8,
    pub(crate) muted: bool,
    pub(crate) forced_muted: bool,
}

impl Default for NativeVolume {
    fn default() -> Self {
        Self(AtomicU32::new(100))
    }
}

impl NativeVolume {
    pub(crate) fn set_device(&self, available: bool, forced_muted: bool) {
        let _ = self
            .0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                let preferences = current & (VOLUME_MASK | MUTED);
                let device =
                    u32::from(available) * AVAILABLE | u32::from(forced_muted) * FORCED_MUTED;
                Some(preferences | device)
            });
        self.publish_audible();
    }

    fn publish_audible(&self) {
        let level = self.level();
        super::sentence_clock::set_audible_output(
            level.available && !level.muted && !level.forced_muted && level.volume_percent > 0,
        );
    }

    pub(crate) fn level(&self) -> OutputLevel {
        let current = self.0.load(Ordering::Relaxed);
        OutputLevel {
            available: current & AVAILABLE != 0,
            volume_percent: (current & VOLUME_MASK) as u8,
            muted: current & MUTED != 0,
            forced_muted: current & FORCED_MUTED != 0,
        }
    }

    pub(crate) fn update(&self, volume_percent: Option<u8>, muted: Option<bool>) {
        let _ = self
            .0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |mut current| {
                if let Some(volume_percent) = volume_percent {
                    current = (current & !VOLUME_MASK) | u32::from(volume_percent.min(100));
                }
                if let Some(muted) = muted {
                    current = (current & !MUTED) | u32::from(muted) * MUTED;
                }
                Some(current)
            });
        self.publish_audible();
    }

    pub(crate) fn gain(&self) -> f32 {
        let current = self.0.load(Ordering::Relaxed);
        if current & (MUTED | FORCED_MUTED) != 0 {
            0.0
        } else {
            (current & VOLUME_MASK) as f32 / 100.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::NativeVolume;

    #[test]
    fn user_mute_preserves_volume_and_cannot_override_forced_mute() {
        let volume = NativeVolume::default();
        volume.set_device(true, false);
        volume.update(Some(50), Some(true));
        assert_eq!(volume.gain(), 0.0);
        assert_eq!(volume.level().volume_percent, 50);
        volume.update(None, Some(false));
        assert_eq!(volume.gain(), 0.5);
        volume.set_device(true, true);
        volume.update(Some(100), Some(false));
        assert_eq!(volume.gain(), 0.0);
        assert!(volume.level().forced_muted);
    }
}
