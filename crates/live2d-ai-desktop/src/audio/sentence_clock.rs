//! 播放句时钟（M2，2026-11-28 rc.3）：把「设备域已播放样本数」映射到
//! 「当前正在播的 epoch / sentence_seq」。
//!
//! rc.2 的教训：只看全局口型电平，只能证明「声卡正在出声」，不能证明
//! 「正在播的是哪一句」。第 3 句的 cue 会在第 1 句出声时被提前应用。
//!
//! # 链路
//!
//! 1. 生产侧（supervisor 线程）：每个 AudioChunk 入环成功后，按已接受的
//!    设备域样本区间 [start,end) 登记 (epoch, sentence_seq)；
//! 2. 消费侧（cpal 回调）：每块把累计已消费样本数写进原子量（只做 store，
//!    不加锁、不分配）；
//! 3. 渲染线程：current_sentence 用已消费样本数在这些区间里查当前句。
//!
//! 区间由生产侧在同一线程按 FIFO 追加，天然有序；查表只在渲染线程（30fps）
//! 做一次短锁，不在音频回调里加锁。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// 保留的最大区间数（每块 PCM 一个；30fps 下足够覆盖数分钟）。
const MAX_SPANS: usize = 1024;
/// 诊断保留的已播完区间数。
const KEEP_PLAYED: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SentenceSpan {
    start: u64,
    end: u64,
    epoch: u64,
    sentence_seq: u64,
}

#[derive(Debug, Default)]
struct Timeline {
    spans: VecDeque<SentenceSpan>,
    /// 最近一次登记的 epoch；epoch 前进时清掉上一轮的区间。
    last_epoch: u64,
    device_samples_per_second: u64,
}

fn timeline() -> &'static Mutex<Timeline> {
    static TIMELINE: OnceLock<Mutex<Timeline>> = OnceLock::new();
    TIMELINE.get_or_init(|| Mutex::new(Timeline::default()))
}

/// cpal 回调发布的累计已消费设备域样本数。
static PLAYED_SAMPLES: AtomicU64 = AtomicU64::new(0);
/// 声卡回调是否真的在跑（dry-run / 无设备时为 false）。
static CLOCK_LIVE: AtomicBool = AtomicBool::new(false);
static AUDIBLE_OUTPUT: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_audible_output(audible: bool) {
    AUDIBLE_OUTPUT.store(audible, Ordering::Relaxed);
}

pub(crate) fn audible_output() -> bool {
    AUDIBLE_OUTPUT.load(Ordering::Relaxed) && clock_live()
}

/// 音频回调每块调用：只做原子写（实时路径，不加锁、不分配）。
pub(crate) fn publish_played(samples: u64) {
    PLAYED_SAMPLES.store(samples, Ordering::Relaxed);
    CLOCK_LIVE.store(true, Ordering::Relaxed);
}

/// 声卡播放时钟是否在走。false 时渲染侧只能走墙钟兜底。
pub(crate) fn clock_live() -> bool {
    CLOCK_LIVE.load(Ordering::Relaxed)
}

/// 生产侧登记一段属于某句的设备域样本区间（入环成功后调用）。
///
/// - epoch 前进：清空上一轮区间（旧 cue 不能再按旧句应用）；
/// - 迟到旧 epoch：忽略，防止乱序把当前句覆盖回去；
/// - 区间为空（没有样本被接受）：不登记。
pub(crate) fn note_sentence_range(epoch: u64, sentence_seq: u64, start: u64, end: u64) {
    if end <= start {
        return;
    }
    let mut tl = timeline().lock().unwrap_or_else(|e| e.into_inner());
    if epoch > tl.last_epoch {
        tl.spans.clear();
        tl.last_epoch = epoch;
    } else if epoch < tl.last_epoch {
        return;
    }
    if let Some(last) = tl.spans.back_mut()
        && last.epoch == epoch && last.sentence_seq == sentence_seq && last.end == start
    {
        last.end = end;
        return;
    }
    tl.spans.push_back(SentenceSpan {
        start,
        end,
        epoch,
        sentence_seq,
    });
    while tl.spans.len() > MAX_SPANS {
        tl.spans.pop_front();
    }
}

pub(crate) fn set_device_samples_per_second(rate: u64) {
    timeline().lock().unwrap_or_else(|e| e.into_inner()).device_samples_per_second = rate;
}

/// 当前正在播放的 (epoch, sentence_seq)；还没进入任何句子时为 None。
pub(crate) fn current_sentence() -> Option<(u64, u64)> {
    current_playback().map(|(key, _)| key)
}

pub(crate) fn current_playback() -> Option<((u64, u64), f64)> {
    let played = PLAYED_SAMPLES.load(Ordering::Acquire);
    let mut tl = timeline().lock().unwrap_or_else(|e| e.into_inner());
    while tl.spans.len() > KEEP_PLAYED && tl.spans.front().is_some_and(|span| span.end <= played) {
        tl.spans.pop_front();
    }
    tl.spans
        .iter()
        .rev()
        .find(|span| played >= span.start && played < span.end)
        .map(|span| ((span.epoch, span.sentence_seq), played as f64 * 1000.0 / tl.device_samples_per_second.max(1) as f64))
}

/// 停止 / 新回合 / 宿主收尾：清空区间。播放位置保留（设备域绝对计数）。
pub(crate) fn reset() {
    let mut tl = timeline().lock().unwrap_or_else(|e| e.into_inner());
    tl.spans.clear();
    tl.last_epoch = 0;
}

/// 诊断快照（/api/v1/render/state 用）。
pub(crate) fn diag_json() -> serde_json::Value {
    let played = PLAYED_SAMPLES.load(Ordering::Relaxed);
    let tl = timeline().lock().unwrap_or_else(|e| e.into_inner());
    let current = tl.spans.iter().rev().find(|span| played >= span.start && played < span.end);
    serde_json::json!({
        "clock_live": clock_live(),
        "played_samples": played,
        "current": current.map(|span| serde_json::json!({
            "epoch": span.epoch,
            "sentence_seq": span.sentence_seq,
            "position_ms": (played - span.start).saturating_mul(1000) / tl.device_samples_per_second.max(1),
        })),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::MutexGuard;

    /// 全局表在并行测试间共享：测试串行化，避免互相看到对方的区间。
    fn guard() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn maps_played_sample_to_the_owning_sentence() {
        let _g = guard();
        reset();
        publish_played(0);
        note_sentence_range(1, 1, 0, 100);
        note_sentence_range(1, 2, 100, 200);
        publish_played(0);
        assert_eq!(current_sentence(), Some((1, 1)));
        publish_played(99);
        assert_eq!(current_sentence(), Some((1, 1)));
        publish_played(100);
        assert_eq!(current_sentence(), Some((1, 2)));
        publish_played(200);
        assert_eq!(current_sentence(), None);
    }

    #[test]
    fn new_epoch_drops_old_spans() {
        let _g = guard();
        reset();
        publish_played(0);
        note_sentence_range(1, 1, 0, 100);
        note_sentence_range(2, 1, 100, 200);
        publish_played(150);
        assert_eq!(current_sentence(), Some((2, 1)));
        publish_played(50);
        assert_eq!(
            current_sentence(),
            None,
            "新 epoch 后旧代次区间必须清掉（旧句区间不能被命中）"
        );
    }

    #[test]
    fn reset_clears_spans_but_keeps_absolute_counter() {
        let _g = guard();
        reset();
        publish_played(500);
        note_sentence_range(3, 7, 500, 600);
        assert_eq!(current_sentence(), Some((3, 7)));
        reset();
        assert_eq!(current_sentence(), None);
        note_sentence_range(4, 1, 600, 700);
        publish_played(600);
        assert_eq!(current_sentence(), Some((4, 1)));
    }

    #[test]
    fn playback_handle_tags_produced_ranges_and_callback_publishes_position() {
        let _g = guard();
        reset();
        let spec = live2d_ai_runtime::AudioSpec::new(8_000, 1).expect("valid spec");
        let (mut handle, mut render) = crate::audio::ring::detached_pair_for_tests(64, spec, spec);
        handle.set_sentence(5, 9);
        let samples = [0.1_f32; 16];
        let mut prepared = crate::audio::PreparedPcm::from_source(&samples, spec, spec);
        assert!(handle.try_enqueue_prepared(&mut prepared).any_accepted());
        let mut buf = [0.0_f32; 8];
        render.render_f32(&mut buf);
        assert_eq!(current_sentence(), Some((5, 9)));
    }

    #[test]
    fn partial_ranges_do_not_match_outside_them() {
        let _g = guard();
        reset();
        publish_played(0);
        note_sentence_range(1, 1, 10, 20);
        publish_played(9);
        assert_eq!(current_sentence(), None);
        publish_played(20);
        assert_eq!(current_sentence(), None);
    }
}
