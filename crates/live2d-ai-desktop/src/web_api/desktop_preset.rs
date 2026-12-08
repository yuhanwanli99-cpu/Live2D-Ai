//! 桌面渲染的动作预设驱动（M2，2026-11-27）。
//!
//! /ws/render 的渲染线程原本只做模型步进 + cpal 口型电平；本模块把 WS 上既有
//! 的 action_cue 帧落到同一套 l2d-preset 状态机（与 wasm 渲染面共用：双槽、
//! 起落曲线、同槽接力、到点放回）。
//!
//! # 范围
//!
//! - 只走 legacy preset_id 路径（导演按句规则表的默认形态）；
//! - v1 三字段 cue（field / x / y / z）暂不支持，按 ignored 计数并记 debug；
//! - 应用 / 撤销的结果写进 /api/v1/render/state 的 preset 段，供会话窗口与验收读取；
//! - 参数写 final_override 层（与 wasm 一致），不覆盖口型 ParamMouthOpenY。
//!
//! # 时钟
//!
//! now_ms 由渲染线程按真实墙钟增量推进（不是固定 60Hz 步长）：TTL 的到点放回
//! 必须按真实时间走，否则 30fps 下会把 1 秒的动作拉成 2 秒。口型仍由 cpal
//! 播放回调发布，两者共用同一帧循环但互不覆盖。

use std::sync::{Mutex, OnceLock};

use l2d_preset::preset::{PresetRuntime, PresetSink, PresetTable};
use serde_json::{Value, json};

/// 队列上限：WS 泵与渲染线程之间最多积压这么多帧 action_cue。
const CUE_QUEUE_CAP: usize = 64;

/// 一条桌面预设事件（回执给 /ws/render 的文本通道，Envelope 为 {type,payload}）。
#[derive(Debug, Clone, PartialEq)]
pub enum PresetEvent {
    /// cue 已应用（preset-applied）。
    Applied {
        id: String,
        ttl_ms: f64,
        intensity: f64,
        epoch: Option<u64>,
        sentence_seq: Option<u64>,
    },
    /// 槽位撤销完成（preset-expired）。
    Expired { id: String },
}

/// 最近一条应用成功的 cue（诊断用）。
#[derive(Debug, Clone, PartialEq)]
pub struct LastCue {
    pub id: String,
    pub epoch: Option<u64>,
    pub sentence_seq: Option<u64>,
    pub ttl_ms: f64,
    pub intensity: f64,
    pub at_ms: f64,
}

/// 桌面渲染线程持有的预设驱动。纯逻辑：参数经 PresetSink 写出，不碰 GPU。
pub struct DesktopPresetDriver {
    runtime: PresetRuntime,
    now_ms: f64,
    /// 播放时钟：只有声卡真的出声时才前进；TTL 与放回都按它算。
    play_ms: f64,
    table: &'static str,
    pub frames: u64,
    pub action_cues: u64,
    pub applied: u64,
    pub ignored: u64,
    pub revoked: u64,
    pub released: u64,
    last: Option<LastCue>,
    /// 已入队、等该句音频真正出声的 cue（FIFO）。
    pending: Vec<PendingCue>,
    silent_ms: f64,
    audible_seen: bool,
    fallback_clock: bool,
    /// 最近一帧看到的播放句；用于诊断与「句内静音兜底」计时。
    last_playing: Option<(u64, u64)>,
    /// 当前句已经进入播放区间多久（墙钟毫秒）。
    sentence_entered_ms: f64,
    /// 最近一次 cue 帧的 epoch（epoch 前进时清旧 cue）。
    last_cue_epoch: Option<u64>,
    /// 因停止/换轮/TTS 失败而未应用的 cue 数。
    dropped: u64,
    events: Vec<PresetEvent>,
}

impl Default for DesktopPresetDriver {
    fn default() -> Self {
        Self::new()
    }
}

/// 等待播放时钟到点的 cue（M2 时钟对齐：动作不抢跑在合成阶段）。
#[derive(Debug, Clone)]
struct PendingCue {
    id: String,
    intensity: Option<f64>,
    ttl_ms: Option<f64>,
    epoch: Option<u64>,
    sentence_seq: Option<u64>,
    queued_at_wall_ms: f64,
}

/// 渲染线程消费的回合生命周期事件（由 WS 帧桥转进来）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleEvent {
    /// 新回合 / stop 事务推进 epoch。
    NewEpoch(u64),
    /// 本轮声卡排空（或 stop 打断后的收尾）。
    VoiceEnded(u64),
    /// 本轮链路错误（TTS/LLM 失败等）。
    Error(u64),
}

impl DesktopPresetDriver {
    /// 新驱动：内建预设表，播放时钟从 0 开始。
    pub fn new() -> Self {
        Self {
            runtime: PresetRuntime::default(),
            now_ms: 0.0,
            play_ms: 0.0,
            table: "builtin",
            frames: 0,
            action_cues: 0,
            applied: 0,
            ignored: 0,
            revoked: 0,
            released: 0,
            last: None,
            pending: Vec::new(),
            silent_ms: 0.0,
            audible_seen: false,
            fallback_clock: false,
            last_playing: None,
            sentence_entered_ms: 0.0,
            last_cue_epoch: None,
            dropped: 0,
            events: Vec::new(),
        }
    }

    /// 用外置表 JSON 替换内建表（assets/actions/presets.json）。坏表回退内建。
    pub fn load_table_json(&mut self, text: &str) -> Result<(), String> {
        let table = PresetTable::from_json(text)?;
        self.runtime.set_table(table);
        self.table = "file";
        Ok(())
    }

    /// 预设表来源：builtin / file（诊断用）。
    #[allow(dead_code)]
    pub fn table_source(&self) -> &'static str {
        self.table
    }

    /// 处理一帧 action_cue.data（{epoch, covers_upto_seq, cues, baseline?, reason?}）。
    ///
    /// **时钟纪律（2026-11-28 rc.3）**：cue 只入队，不在这里应用。
    /// 应用时机 = 该 cue 自己的 (epoch, sentence_seq) 真正进入声卡播放区间，
    /// 且该句已有实际输出（详见 [Self::step]）。
    pub fn on_action_cue(&mut self, data: &Value, sink: &mut impl PresetSink) {
        self.action_cues += 1;
        let frame_epoch = data.get("epoch").and_then(Value::as_u64);
        if let Some(epoch) = frame_epoch
            && self.last_cue_epoch.is_some_and(|last| epoch < last)
        {
            // 迟到的旧代次 cue：新回合已经开始，不能再入队。
            return;
        }
        if let Some(epoch) = frame_epoch
            && self.last_cue_epoch.is_none_or(|old| epoch > old)
        {
            // 新回合的 cue 到达：旧代的待应用 cue 一律作废，旧动作放回。
            let before = self.pending.len();
            self.pending.retain(|cue| cue.epoch == Some(epoch));
            self.dropped += before.saturating_sub(self.pending.len()) as u64;
            if self.has_active() {
                self.revoke(sink);
            }
            self.last_cue_epoch = Some(epoch);
        }
        if data.get("baseline").and_then(Value::as_bool) == Some(true) {
            self.dropped += self.pending.len() as u64;
            self.pending.clear();
            self.revoke(sink);
        }
        let cues = data
            .get("cues")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for cue in &cues {
            self.enqueue_cue(cue, frame_epoch);
        }
    }

    /// 回合生命周期：停止、新回合、排空、链路错误。
    ///
    /// - 新 epoch：旧 cue 作废、动作放回（旧播放时钟不再有效）；
    /// - voice_ended：本轮已经没有更多音频会播；仍未应用的 cue 是 TTS 失败/静音
    ///   句且错过了回退窗口，记 dropped，不再跨轮补播；
    /// - error：同 epoch 的失败轮，未应用 cue 作废。
    pub fn on_lifecycle(&mut self, event: LifecycleEvent, sink: &mut impl PresetSink) {
        match event {
            LifecycleEvent::NewEpoch(epoch) => {
                if self.last_cue_epoch.is_none_or(|old| epoch > old) {
                    self.dropped += self.pending.len() as u64;
                    self.pending.clear();
                    if self.has_active() {
                        self.revoke(sink);
                    }
                    self.last_cue_epoch = Some(epoch);
                }
            }
            LifecycleEvent::VoiceEnded(epoch) | LifecycleEvent::Error(epoch) => {
                let before = self.pending.len();
                self.pending.retain(|cue| cue.epoch != Some(epoch));
                let dropped = before.saturating_sub(self.pending.len());
                if dropped > 0 {
                    self.dropped += dropped as u64;
                    tracing::info!(
                        target: "mod",
                        epoch,
                        dropped,
                        "本轮结束：未等到播放句的 cue 不再应用"
                    );
                }
            }
        }
    }

    /// cue 先做 legacy 形态校验并入队；未知 id 等到真正应用时再计 ignored。
    fn enqueue_cue(&mut self, cue: &Value, frame_epoch: Option<u64>) {
        if cue.get("field").is_some() {
            self.ignored += 1;
            tracing::debug!(target: "mod", "桌面动作预设跳过 v1 三字段 cue（M2 未接）");
            return;
        }
        let Some(id) = cue.get("preset_id").and_then(Value::as_str) else {
            self.ignored += 1;
            return;
        };
        self.pending.push(PendingCue {
            id: id.to_string(),
            intensity: cue.get("intensity").and_then(Value::as_f64),
            ttl_ms: cue.get("ttl_ms").and_then(Value::as_f64),
            epoch: cue.get("epoch").and_then(Value::as_u64).or(frame_epoch),
            sentence_seq: cue.get("sentence_seq").and_then(Value::as_u64),
            queued_at_wall_ms: self.now_ms,
        });
    }

    pub(super) fn set_scales(&mut self, scales: l2d_preset::preset::PresetScales) {
        self.runtime.set_scales(scales);
    }

    pub(super) fn preview(
        &mut self, preview: super::render_control::Preview, sink: &mut impl PresetSink,
    ) -> bool {
        let command = self.runtime.resolve(
            Some(&preview.id), preview.intensity, preview.ttl_ms, Some("preview"),
        );
        let l2d_preset::preset::PresetCommand::Apply { intensity, ttl_ms, .. } = &command else {
            return self.runtime.handle(command, self.play_ms, sink);
        };
        let (intensity, ttl_ms) = (*intensity, *ttl_ms);
        if !self.runtime.handle(command, self.play_ms, sink) {
            return false;
        }
        if crate::audio::sentence_clock::current_sentence().is_none() {
            self.audible_seen = false;
        }
        self.events.push(PresetEvent::Applied {
            id: preview.id, ttl_ms, intensity: f64::from(intensity), epoch: None, sentence_seq: None,
        });
        true
    }

    fn has_active(&self) -> bool {
        self.face_id().is_some() || self.gesture_id().is_some()
    }

    /// 应用队首 cue（播放时钟 = self.play_ms）。
    fn apply_pending(&mut self, sink: &mut impl PresetSink) {
        let Some(cue) = self.pending.first().cloned() else {
            return;
        };
        self.pending.remove(0);
        let cmd = self.runtime.resolve(
            Some(cue.id.as_str()),
            cue.intensity,
            cue.ttl_ms,
            Some("action_cue"),
        );
        if self.runtime.handle(cmd, self.play_ms, sink) {
            self.applied += 1;
            self.last = Some(LastCue {
                id: cue.id.clone(),
                epoch: cue.epoch,
                sentence_seq: cue.sentence_seq,
                ttl_ms: cue.ttl_ms.unwrap_or(0.0),
                intensity: cue.intensity.unwrap_or(0.0),
                at_ms: self.play_ms,
            });
            self.events.push(PresetEvent::Applied {
                id: cue.id.clone(),
                ttl_ms: cue.ttl_ms.unwrap_or(0.0),
                intensity: cue.intensity.unwrap_or(0.0),
                epoch: cue.epoch,
                sentence_seq: cue.sentence_seq,
            });
            tracing::info!(
                target: "mod",
                preset = %cue.id,
                epoch = ?cue.epoch,
                sentence_seq = ?cue.sentence_seq,
                ttl_ms = ?cue.ttl_ms,
                play_ms = self.play_ms,
                "桌面动作预设已应用（播放句时钟）"
            );
        } else {
            self.ignored += 1;
            tracing::debug!(target: "mod", preset = %cue.id, "桌面动作预设未知 id，忽略");
        }
    }

    /// 整表放回（baseline / 会话停止 / 音频收尾）。
    pub fn revoke(&mut self, sink: &mut impl PresetSink) {
        let cmd = self.runtime.resolve(
            Some(l2d_preset::preset::REVOKE_ID),
            None,
            None,
            Some("revoke"),
        );
        if self.runtime.handle(cmd, self.play_ms, sink) {
            self.revoked += 1;
            tracing::info!(target: "mod", "桌面动作预设整表放回");
        }
    }

    /// 每帧推进**播放时钟**：声卡真的在出声，或已经进入某一句的播放区间
    /// （静音句也有区间），时钟才前进；TTL 与放回都按这个时钟走。
    ///
    /// cue 的应用门：必须等到它自己的 (epoch, sentence_seq) 进入播放区间，
    /// 且该句已有实际输出；该句一直静音时在句内 250ms 后按静音回退应用。
    /// 无音频设备（clock_live=false）时保留 15 秒墙钟兜底。
    pub fn frame(&mut self, dt_ms: f64, sink: &mut impl PresetSink) {
        let mouth = super::render_stream::published_mouth();
        let playing = crate::audio::sentence_clock::current_sentence();
        let clock_live = crate::audio::sentence_clock::clock_live();
        self.step(dt_ms, sink, mouth, playing, clock_live);
    }

    /// 生产帧循环调用；测试用注入电平/播放句（不碰进程级原子量，避免并行测试互扰）。
    #[cfg(test)]
    fn frame_at(
        &mut self,
        dt_ms: f64,
        sink: &mut impl PresetSink,
        mouth: f32,
        playing: Option<(u64, u64)>,
        clock_live: bool,
    ) {
        self.step(dt_ms, sink, mouth, playing, clock_live);
    }

    fn step(
        &mut self,
        dt_ms: f64,
        sink: &mut impl PresetSink,
        mouth: f32,
        playing: Option<(u64, u64)>,
        clock_live: bool,
    ) {
        let dt = if dt_ms.is_finite() && dt_ms > 0.0 {
            dt_ms
        } else {
            0.0
        };
        self.now_ms += dt;
        self.frames += 1;
        if playing != self.last_playing {
            self.last_playing = playing;
            self.sentence_entered_ms = 0.0;
        } else if playing.is_some() {
            self.sentence_entered_ms += dt;
        }
        let audible = mouth > 0.01;
        if audible {
            self.silent_ms = 0.0;
            self.audible_seen = true;
        } else {
            self.silent_ms += dt;
        }
        // 播放时钟：有声，或已进入某句的播放区间（含静音句），才推进。
        if audible || playing.is_some() {
            self.play_ms += dt;
        }
        if !self.has_active() && !self.pending.is_empty() {
            let front = &self.pending[0];
            let sentence_matched = match (front.epoch, front.sentence_seq) {
                (Some(epoch), Some(seq)) => playing == Some((epoch, seq)),
                (None, Some(seq)) => playing.map(|(_, playing_seq)| playing_seq) == Some(seq),
                _ => false,
            };
            let legacy = front.sentence_seq.is_none();
            let waited = self.now_ms - front.queued_at_wall_ms;
            let apply_now = if legacy {
                audible || (!clock_live && waited >= 15000.0)
            } else {
                (sentence_matched && (audible || self.sentence_entered_ms >= 250.0))
                    || (!clock_live && waited >= 15000.0)
            };
            if apply_now {
                if !audible && sentence_matched {
                    self.fallback_clock = true;
                    tracing::info!(
                        target: "mod",
                        sentence_seq = ?front.sentence_seq,
                        "该句持续静音：按播放句时钟回退应用 cue"
                    );
                } else if !clock_live && !sentence_matched {
                    self.fallback_clock = true;
                }
                self.apply_pending(sink);
            }
        }
        if self.fallback_clock && !audible && playing.is_none() {
            self.play_ms += dt;
        }
        // 没有在播（也不在等第一声）时，用墙钟推进播放时钟：让放回段能走完。
        if !audible
            && !self.audible_seen
            && playing.is_none()
            && (self.has_active() || self.pending.is_empty())
        {
            self.play_ms += dt;
        }
        if self.has_active() && self.audible_seen && self.silent_ms >= 500.0 {
            self.revoke(sink);
            self.audible_seen = false;
        }
        let before = (self.face_id(), self.gesture_id());
        self.runtime.apply_frame(self.play_ms, sink);
        let after = (self.face_id(), self.gesture_id());
        if let (Some(id), None) = (before.0, &after.0) {
            self.released += 1;
            self.events.push(PresetEvent::Expired { id });
        }
        if let (Some(id), None) = (before.1, &after.1) {
            self.released += 1;
            self.events.push(PresetEvent::Expired { id });
        }
    }

    fn face_id(&self) -> Option<String> {
        self.runtime.active_face().map(|a| a.spec.id.to_string())
    }

    fn gesture_id(&self) -> Option<String> {
        self.runtime.active_gesture().map(|a| a.spec.id.to_string())
    }

    /// 取走待回执事件（渲染线程广播后清空）。
    pub fn take_events(&mut self) -> Vec<PresetEvent> {
        std::mem::take(&mut self.events)
    }

    /// 到点剩余毫秒（两槽取最晚；播放时钟）。
    pub fn remaining_ms(&self) -> Option<f64> {
        self.runtime.remaining_ms(self.play_ms)
    }

    /// 诊断快照（/api/v1/render/state 的 preset 段）。
    pub fn diag_json(&self) -> Value {
        json!({
            "table": self.table,
            "frames": self.frames,
            "action_cues": self.action_cues,
            "applied": self.applied,
            "ignored": self.ignored,
            "revoked": self.revoked,
            "released": self.released,
            "queued": self.pending.len(),
            "dropped": self.dropped,
            "play_ms": self.play_ms,
            "clock_live": crate::audio::sentence_clock::clock_live(),
            "playing_sentence": self.last_playing.map(|(epoch, sentence_seq)| json!({
                "epoch": epoch,
                "sentence_seq": sentence_seq,
            })),
            "pending": self.pending.iter().take(8).map(|cue| json!({
                "id": cue.id,
                "epoch": cue.epoch,
                "sentence_seq": cue.sentence_seq,
                "queued_ms": cue.queued_at_wall_ms,
            })).collect::<Vec<_>>(),
            "active_face": self.face_id(),
            "active_gesture": self.gesture_id(),
            "remaining_ms": self.remaining_ms(),
            "last": self.last.as_ref().map(|last| json!({
                "id": last.id,
                "epoch": last.epoch,
                "sentence_seq": last.sentence_seq,
                "ttl_ms": last.ttl_ms,
                "intensity": last.intensity,
                "at_ms": last.at_ms,
            })),
        })
    }
}

/// 孤儿规则包装：l2d-preset 的 PresetSink 是外部 trait、l2d 的
/// ModelRendererCore 是外部类型，只能在本地新类型上实现。
pub struct CorePresetSink<'a>(pub &'a mut l2d::renderer::ModelRendererCore);

impl PresetSink for CorePresetSink<'_> {
    fn override_param(&mut self, id: &str, value: f32) -> bool {
        self.0.override_parameter(id, value)
    }

    fn clear_override_param(&mut self, id: &str) -> bool {
        self.0.clear_override_parameter(id)
    }
}

/// 进程内单例：WS 泵投递 cue、渲染线程取 cue、HTTP 读诊断。
#[derive(Default)]
pub struct PresetBridge {
    cues: Mutex<Vec<Value>>,
    lifecycles: Mutex<Vec<LifecycleEvent>>,
    diag: Mutex<Option<Value>>,
}

impl PresetBridge {
    /// 投递一帧 action_cue 的 data；超上限丢最旧的（不拖住 WS 泵）。
    pub fn push_action_cue(&self, data: Value) {
        let mut queue = self.cues.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() >= CUE_QUEUE_CAP {
            queue.remove(0);
        }
        queue.push(data);
    }

    /// 投递一条回合生命周期事件。
    pub fn push_lifecycle(&self, event: LifecycleEvent) {
        let mut queue = self.lifecycles.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() >= CUE_QUEUE_CAP {
            queue.remove(0);
        }
        queue.push(event);
    }

    /// 渲染线程每帧取走全部待处理 cue。
    pub fn take_action_cues(&self) -> Vec<Value> {
        let mut queue = self.cues.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *queue)
    }

    /// 渲染线程每帧取走全部生命周期事件。
    pub fn take_lifecycles(&self) -> Vec<LifecycleEvent> {
        let mut queue = self.lifecycles.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *queue)
    }

    /// 更新诊断快照（渲染线程每若干帧写一次）。
    pub fn set_diag(&self, diag: Value) {
        *self.diag.lock().unwrap_or_else(|e| e.into_inner()) = Some(diag);
    }

    /// 读诊断快照（HTTP 只读端点用；渲染线程还没起来时给 idle）。
    pub fn diag(&self) -> Value {
        self.diag
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(|| json!({"table": null, "status": "idle"}))
    }
}

/// 进程内预设桥（单例）。
pub fn bridge() -> &'static PresetBridge {
    static BRIDGE: OnceLock<PresetBridge> = OnceLock::new();
    BRIDGE.get_or_init(PresetBridge::default)
}

/// WS 投影出的帧 → 投递给桌面渲染。
///
/// 这是桌面渲染与 WS 广播的唯一接头：app_event_to_ws_frame 的输出与 baseline
/// 直接广播的帧都走这里，不新增帧型、不改既有 wire。
///
/// - action_cue：按句 cue；
/// - runtime_status(new_epoch / voice_ended)：回合边界；
/// - error：失败轮，未应用的 cue 作废。
pub fn forward_ws_frame(frame: &Value) {
    let Some(kind) = frame.get("type").and_then(Value::as_str) else {
        return;
    };
    let Some(data) = frame.get("data") else {
        return;
    };
    match kind {
        "action_cue" => bridge().push_action_cue(data.clone()),
        "runtime_status" => {
            let event = data.get("event").and_then(Value::as_str);
            let epoch = data.get("epoch").and_then(Value::as_u64);
            match (event, epoch) {
                (Some("new_epoch"), Some(epoch)) => {
                    bridge().push_lifecycle(LifecycleEvent::NewEpoch(epoch))
                }
                (Some("voice_ended"), Some(epoch)) => {
                    bridge().push_lifecycle(LifecycleEvent::VoiceEnded(epoch))
                }
                _ => {}
            }
        }
        "error" => {
            if let Some(epoch) = data.get("epoch").and_then(Value::as_u64) {
                bridge().push_lifecycle(LifecycleEvent::Error(epoch));
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// 记录 override 写入 / 清除的假 sink。
    #[derive(Default)]
    struct RecordingSink {
        values: BTreeMap<String, f32>,
        cleared: Vec<String>,
    }

    impl PresetSink for RecordingSink {
        fn override_param(&mut self, id: &str, value: f32) -> bool {
            self.values.insert(id.to_string(), value);
            true
        }

        fn clear_override_param(&mut self, id: &str) -> bool {
            self.values.remove(id);
            self.cleared.push(id.to_string());
            true
        }
    }

    fn cue_frame_epoch(epoch: u64, cues: Value) -> Value {
        json!({"epoch": epoch, "covers_upto_seq": 0, "cues": cues})
    }

    fn cue_frame(cues: Value) -> Value {
        cue_frame_epoch(1, cues)
    }

    fn smile_cue(sentence_seq: u64) -> Value {
        json!([{"sentence_seq": sentence_seq, "preset_id": "smile", "intensity": 1, "ttl_ms": 2000}])
    }

    /// rc.2 验收缺陷回归：第 3 句的 cue 不能在第 1 句播放时被应用。
    #[test]
    fn later_sentence_cue_waits_until_its_own_sentence_plays() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(&cue_frame(smile_cue(3)), &mut sink);
        // 第 1 句正在出声：cue 属于第 3 句，必须一直待处理。
        for _ in 0..15 {
            driver.frame_at(100.0, &mut sink, 0.2, Some((1, 1)), true);
        }
        assert_eq!(driver.applied, 0, "后一句 cue 不得在前一句播放时应用");
        assert_eq!(driver.diag_json()["queued"], 1);
        assert_eq!(driver.diag_json()["playing_sentence"]["sentence_seq"], 1);
        // 第 2 句仍不应用。
        for _ in 0..10 {
            driver.frame_at(100.0, &mut sink, 0.2, Some((1, 2)), true);
        }
        assert_eq!(driver.applied, 0);
        // 第 3 句真正开始出声：同一帧应用，并且记录的是第 3 句。
        driver.frame_at(16.0, &mut sink, 0.2, Some((1, 3)), true);
        assert_eq!(driver.applied, 1);
        assert_eq!(driver.diag_json()["last"]["sentence_seq"], 3);
        assert_eq!(driver.diag_json()["playing_sentence"]["sentence_seq"], 3);
    }

    /// cue 不抢跑：本句音频还没进入播放区间（TTS 合成期）时只入队。
    #[test]
    fn cue_waits_for_own_sentence_to_enter_playback() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(&cue_frame(smile_cue(3)), &mut sink);
        // 2 秒静音（TTS 合成期 + 等待入环）：没有播放句，不能应用。
        for _ in 0..20 {
            driver.frame_at(100.0, &mut sink, 0.0, None, true);
        }
        assert_eq!(driver.applied, 0, "有声音之前不能应用动作");
        assert_eq!(driver.diag_json()["queued"], 1);
        // 第 3 句进入播放区间但还没有实际输出：不足句内静音兜底窗口，不能应用。
        driver.frame_at(30.0, &mut sink, 0.0, Some((1, 3)), true);
        assert_eq!(driver.applied, 0);
        // 第一次非零电平：同一句才应用。
        driver.frame_at(16.0, &mut sink, 0.2, Some((1, 3)), true);
        assert_eq!(driver.applied, 1);
        assert_eq!(driver.diag_json()["last"]["sentence_seq"], 3);
        // 有声 2.1 秒：到期放回。
        for _ in 0..21 {
            driver.frame_at(100.0, &mut sink, 0.2, Some((1, 3)), true);
        }
        assert!(driver.released >= 1, "ttl 按有声时长到点必须放回");
        assert_eq!(driver.diag_json()["active_face"], Value::Null);
    }

    /// 静音句回退：该句已进入播放区间但一直没电平，250ms 后按播放句时钟应用。
    #[test]
    fn silent_sentence_falls_back_inside_its_own_sentence() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(&cue_frame(smile_cue(3)), &mut sink);
        for _ in 0..5 {
            driver.frame_at(30.0, &mut sink, 0.0, Some((1, 3)), true);
        }
        assert_eq!(driver.applied, 0, "不足 250ms 不能抢跑");
        for _ in 0..5 {
            driver.frame_at(30.0, &mut sink, 0.0, Some((1, 3)), true);
        }
        assert_eq!(driver.applied, 1, "静音句应在句内按播放时钟回退应用");
        assert_eq!(driver.diag_json()["last"]["sentence_seq"], 3);
    }

    /// 无音频设备（clock_live=false）保留 15 秒墙钟兜底。
    #[test]
    fn no_audio_clock_uses_wall_clock_fallback() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(&cue_frame(smile_cue(3)), &mut sink);
        for _ in 0..149 {
            driver.frame_at(100.0, &mut sink, 0.0, None, false);
        }
        assert_eq!(driver.applied, 0);
        driver.frame_at(100.0, &mut sink, 0.0, None, false);
        assert_eq!(driver.applied, 1, "无音频时钟必须走墙钟兜底");
    }

    /// 慢合成但声卡时钟在走：不能因为固定超时提前应用。
    #[test]
    fn slow_synthesis_keeps_waiting_when_audio_clock_is_live() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(&cue_frame(smile_cue(3)), &mut sink);
        for _ in 0..300 {
            driver.frame_at(100.0, &mut sink, 0.0, None, true);
        }
        assert_eq!(driver.applied, 0, "有声路径不能被 15s 墙钟兜底抢跑");
        assert_eq!(driver.diag_json()["queued"], 1);
        driver.frame_at(16.0, &mut sink, 0.2, Some((1, 3)), true);
        assert_eq!(driver.applied, 1);
    }

    /// 有声后停播：静音 500ms 内放回，不赖到下一句。
    #[test]
    fn silence_after_voice_revokes() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(&cue_frame(smile_cue(1)), &mut sink);
        driver.frame_at(16.0, &mut sink, 0.3, Some((1, 1)), true);
        assert_eq!(driver.diag_json()["active_face"], "smile");
        let mut guard = 0;
        while driver.diag_json()["active_face"] != Value::Null && guard < 1000 {
            driver.frame_at(16.0, &mut sink, 0.0, Some((1, 1)), true);
            guard += 1;
        }
        assert_eq!(
            driver.diag_json()["active_face"],
            Value::Null,
            "静音放回未在 {guard} 帧内走完"
        );
        assert!(driver.revoked >= 1);
    }

    #[test]
    fn legacy_expression_cue_applies_writes_and_undoes() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(
            &cue_frame(
                json!([{"sentence_seq": 3, "preset_id": "smile", "intensity": 2, "ttl_ms": 100}]),
            ),
            &mut sink,
        );
        assert_eq!(driver.applied, 0, "未出声时只入队");
        driver.frame_at(16.0, &mut sink, 0.2, Some((1, 3)), true);
        assert_eq!(driver.applied, 1);
        assert_eq!(driver.diag_json()["active_face"], "smile");
        assert_eq!(driver.diag_json()["last"]["sentence_seq"], 3);
        assert!(!sink.values.is_empty(), "应用后必须写出 final_override");
        let written_after_apply = sink.values.len();
        for _ in 0..30 {
            driver.frame_at(16.0, &mut sink, 0.2, Some((1, 3)), true);
        }
        assert!(driver.released >= 1, "表情到点必须撤销");
        assert_eq!(driver.diag_json()["active_face"], Value::Null);
        assert_eq!(sink.values.len(), 0, "撤销后 override 必须清空");
        assert!(sink.cleared.len() >= written_after_apply);
    }

    #[test]
    fn gesture_release_walks_back_before_clearing() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(
            &cue_frame(
                json!([{"sentence_seq": 1, "preset_id": "nod", "intensity": 1, "ttl_ms": 100}]),
            ),
            &mut sink,
        );
        driver.frame_at(16.0, &mut sink, 0.2, Some((1, 1)), true);
        assert_eq!(driver.diag_json()["active_gesture"], "nod");
        assert!(!sink.values.is_empty());
        let mut guard = 0;
        while driver.diag_json()["active_gesture"] != Value::Null && guard < 60 {
            driver.frame_at(16.0, &mut sink, 0.2, Some((1, 1)), true);
            guard += 1;
        }
        assert_eq!(driver.diag_json()["active_gesture"], Value::Null);
        assert!(driver.released >= 1);
        assert_eq!(sink.values.len(), 0);
    }

    #[test]
    fn baseline_revokes_active_presets() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(
            &cue_frame(
                json!([{"sentence_seq": 1, "preset_id": "smile", "intensity": 1, "ttl_ms": 100}]),
            ),
            &mut sink,
        );
        driver.frame_at(16.0, &mut sink, 0.2, Some((1, 1)), true);
        driver.on_action_cue(
            &json!({"baseline": true, "reason": "stop", "cues": []}),
            &mut sink,
        );
        assert_eq!(driver.revoked, 1);
        for _ in 0..240 {
            driver.frame_at(16.0, &mut sink, 0.0, None, true);
        }
        assert_eq!(driver.diag_json()["active_face"], Value::Null);
        assert_eq!(sink.values.len(), 0);
    }

    /// 新回合 / stop 推进 epoch：旧 cue 不再应用。
    #[test]
    fn new_epoch_drops_old_pending_cue() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(&cue_frame_epoch(1, smile_cue(3)), &mut sink);
        assert_eq!(driver.diag_json()["queued"], 1);
        driver.on_action_cue(&cue_frame_epoch(2, json!([])), &mut sink);
        assert_eq!(driver.diag_json()["queued"], 0);
        assert_eq!(driver.dropped, 1);
        driver.frame_at(16.0, &mut sink, 0.2, Some((1, 3)), true);
        assert_eq!(driver.applied, 0, "旧 epoch 的 cue 不能复活");
    }

    /// voice_ended：本轮不会再播的 cue 记 dropped，不跨轮补播。
    #[test]
    fn voice_ended_drops_unplayed_cue() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(&cue_frame_epoch(7, smile_cue(3)), &mut sink);
        driver.on_lifecycle(LifecycleEvent::VoiceEnded(7), &mut sink);
        assert_eq!(driver.diag_json()["queued"], 0);
        assert_eq!(driver.dropped, 1);
        driver.frame_at(16.0, &mut sink, 0.2, Some((7, 3)), true);
        assert_eq!(driver.applied, 0);
    }

    #[test]
    fn unknown_id_and_v1_cues_are_ignored_without_writing() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(
            &cue_frame(json!([
                {"sentence_seq": 1, "preset_id": "not_a_preset", "intensity": 1, "ttl_ms": 100},
                {"sentence_seq": 2, "field": "head", "id": "nod", "x": 0.0, "ttl_ms": 100}
            ])),
            &mut sink,
        );
        assert_eq!(driver.ignored, 1, "v1 三字段 cue 在入队时就计 ignored");
        driver.frame_at(16.0, &mut sink, 0.2, Some((1, 1)), true);
        assert_eq!(driver.applied, 0);
        assert_eq!(driver.ignored, 2, "未知 id 在应用时计 ignored");
        assert!(sink.values.is_empty());
    }

    #[test]
    fn bad_table_json_is_rejected_and_builtin_stays() {
        let mut driver = DesktopPresetDriver::new();
        assert!(driver.load_table_json("{not json").is_err());
        assert_eq!(driver.table_source(), "builtin");
    }

    #[test]
    fn forward_ws_frame_takes_cues_and_lifecycles() {
        bridge().take_action_cues();
        bridge().take_lifecycles();
        forward_ws_frame(&json!({"type": "text_delta", "data": {"text": "x"}}));
        assert!(bridge().take_action_cues().is_empty());
        forward_ws_frame(&json!({"type": "action_cue", "data": cue_frame(json!([]))}));
        let got = bridge().take_action_cues();
        assert_eq!(got.len(), 1);
        forward_ws_frame(
            &json!({"type": "runtime_status", "data": {"event": "new_epoch", "epoch": 9}}),
        );
        forward_ws_frame(&json!({"type": "error", "data": {"epoch": 9}}));
        assert_eq!(
            bridge().take_lifecycles(),
            vec![LifecycleEvent::NewEpoch(9), LifecycleEvent::Error(9)]
        );
    }
}
