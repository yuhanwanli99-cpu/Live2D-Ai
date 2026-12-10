//! 桌面表演：按播放句或墙钟启动动作，统一交给三字段执行器。

use std::collections::BTreeSet;
use std::sync::{Mutex, OnceLock};

use crate::supervisor::performance_wiring::{ModelPerformance, bind_model_performance};
use l2d::pose_stack::{Clip, ClipFrame};

use l2d_preset::preset::{Anchor, Field, FieldCue, FieldMap, FieldRuntime, PlaybackClock, PresetSink, PresetTable};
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
    runtime: FieldRuntime,
    presets: PresetTable,
    writes: Vec<l2d_preset::preset::FrameWrite>,
    clips: Vec<(String, Clip)>,
    authored: Vec<l2d_preset::preset::AuthoredFrame>,
    clock: PlaybackClock,
    silent_sentences: BTreeSet<u64>,
    drained: bool,
    wall_next_at: f64,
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
    last_playing: Option<(u64, u64)>,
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
    field: Option<FieldCue>,
}

/// 渲染线程消费的回合生命周期事件（由 WS 帧桥转进来）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleEvent {
    /// 新回合 / stop 事务推进 epoch。
    NewEpoch(u64),
    /// 本轮声卡排空（或 stop 打断后的收尾）。
    VoiceEnded(u64),
    TurnStarted(u64),
    SilentSentence(u64, u64),
}

impl DesktopPresetDriver {
    /// 新驱动：内建预设表，播放时钟从 0 开始。
    pub fn new() -> Self {
        let mut runtime = FieldRuntime::default();
        runtime.use_relative_eyes();
        Self {
            runtime,
            presets: PresetTable::builtin(),
            writes: Vec::new(),
            clips: Vec::new(),
            authored: Vec::new(),
            clock: PlaybackClock::default(),
            silent_sentences: BTreeSet::new(),
            drained: false,
            wall_next_at: 0.0,
            table: "builtin",
            frames: 0,
            action_cues: 0,
            applied: 0,
            ignored: 0,
            revoked: 0,
            released: 0,
            last: None,
            pending: Vec::new(),
            last_playing: None,
            last_cue_epoch: None,
            dropped: 0,
            events: Vec::new(),
        }
    }

    /// 用外置表 JSON 替换内建表（assets/actions/presets.json）。坏表回退内建。
    pub fn load_table_json(&mut self, text: &str) -> Result<(), String> {
        let table = PresetTable::from_json(text)?;
        self.presets = table;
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
            self.start_turn(epoch, sink);
        }
        if data.get("baseline").and_then(Value::as_bool) == Some(true) {
            self.dropped += self.pending.len() as u64;
            self.pending.clear();
            self.revoke(sink);
            self.silent_sentences.clear();
            self.drained = false;
            self.wall_next_at = self.clock.now_ms();
        }
        let cues = data
            .get("cues")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for cue in &cues {
            self.enqueue_cue(cue, frame_epoch);
        }
        self.pending.sort_by_key(|cue| cue.sentence_seq.unwrap_or(0));
    }

    /// 同一回合中，只把确实没有音频的句子交给墙钟。
    pub fn on_lifecycle(&mut self, event: LifecycleEvent, sink: &mut impl PresetSink) {
        match event {
            LifecycleEvent::NewEpoch(epoch) if self.last_cue_epoch.is_none_or(|old| epoch > old) => {
                self.start_turn(epoch, sink);
            }
            LifecycleEvent::TurnStarted(epoch) if self.last_cue_epoch.is_none_or(|old| epoch >= old) => {
                self.start_turn(epoch, sink);
            }
            LifecycleEvent::VoiceEnded(epoch)
                if self.last_cue_epoch == Some(epoch) => {
                self.drained = true;
            }
            LifecycleEvent::SilentSentence(epoch, sentence) if self.last_cue_epoch == Some(epoch) => {
                self.silent_sentences.insert(sentence);
            }
            _ => {}
        }
    }

    fn start_turn(&mut self, epoch: u64, sink: &mut impl PresetSink) {
        self.dropped += self.pending.len() as u64;
        self.pending.clear();
        self.silent_sentences.clear();
        self.drained = false;
        self.wall_next_at = self.clock.now_ms();
        self.last_cue_epoch = Some(epoch);
        if self.has_active() {
            self.revoke(sink);
        }
    }

    /// cue 先做 legacy 形态校验并入队；未知 id 等到真正应用时再计 ignored。
    fn enqueue_cue(&mut self, cue: &Value, frame_epoch: Option<u64>) {
        let field = if cue.get("field").is_some() {
            match FieldCue::from_json(cue) {
                Ok(cue) => Some(cue),
                Err(_) => { self.ignored += 1; return; }
            }
        } else { None };
        let id = field.as_ref().map(|cue| cue.id.as_deref().unwrap_or(cue.field.as_str()))
            .or_else(|| cue.get("preset_id").and_then(Value::as_str));
        let Some(id) = id else { self.ignored += 1; return; };
        self.pending.push(PendingCue {
            id: id.to_string(),
            intensity: cue.get("intensity").and_then(Value::as_f64),
            ttl_ms: cue.get("ttl_ms").and_then(Value::as_f64),
            epoch: cue.get("epoch").and_then(Value::as_u64).or(frame_epoch),
            sentence_seq: cue.get("sentence_seq").and_then(Value::as_u64),
            queued_at_wall_ms: self.clock.now_ms(),
            field,
        });
    }

    pub(super) fn set_scales(&mut self, scales: l2d_preset::preset::PresetScales) {
        self.runtime.set_scales(scales);
    }

    pub(super) fn set_model(&mut self, id: &str, core: &l2d::renderer::ModelRendererCore) {
        self.runtime.set_map(FieldMap::for_model(id));
        let ModelPerformance { bindings, clips } =
            bind_model_performance(core.authored_catalog(), |target, param| {
                core.supports_authored_target(target, param)
            });
        self.runtime.set_authored_bindings(bindings);
        self.clips = clips;
        self.authored.clear();
    }

    pub(super) fn preview(
        &mut self, preview: super::render_control::Preview, sink: &mut impl PresetSink,
    ) -> bool {
        if !preview.cues.is_empty() {
            let parsed: Result<Vec<_>, _> = preview.cues.iter().map(FieldCue::from_json).collect();
            let Ok(cues) = parsed else { return false; };
            let mut seen = [false; 3];
            for cue in &cues {
                let has_params = match cue.field {
                    Field::Expression => cue
                        .id
                        .as_deref()
                        .is_some_and(|id| self.runtime.map().expression_targets(id).is_some()),
                    _ => {
                        cue.x.is_some()
                            || cue.y.is_some()
                            || cue.z.is_some()
                            || (cue.field == Field::Body && cue.id.as_deref() == Some("wave"))
                    }
                };
                if !has_params || std::mem::replace(&mut seen[cue.field.index()], true) {
                    return false;
                }
            }
            self.revoke(sink);
            for mut cue in cues {
                cue.has_epoch = false;
                cue.at = Anchor::Now;
                cue.hold = false;
                self.runtime.accept_cue(cue, self.clock.now_ms());
            }
            return true;
        }
        if preview.id == "none" {
            self.revoke(sink);
            return true;
        }
        if self.presets.get(&preview.id).is_none() { return false; }
        self.revoke(sink);
        let Some((ttl_ms, intensity)) = self.start_preset(&preview.id, preview.intensity, preview.ttl_ms) else { return false };
        self.events.push(PresetEvent::Applied {
            id: preview.id, ttl_ms, intensity, epoch: None, sentence_seq: None,
        });
        true
    }

    fn start_preset(&mut self, id: &str, intensity: Option<f64>, ttl_ms: Option<f64>) -> Option<(f64, f64)> {
        let spec = self.presets.get(id)?;
        let intensity = intensity.filter(|v| v.is_finite()).unwrap_or(1.0).clamp(0.0, 3.0);
        let ttl_ms = ttl_ms.filter(|v| v.is_finite() && *v > 0.0).unwrap_or(spec.duration_ms).min(5000.0);
        self.runtime.accept_preset(spec, intensity as f32, ttl_ms, self.clock.now_ms());
        Some((ttl_ms, intensity))
    }

    fn has_active(&self) -> bool {
        self.face_id().is_some() || self.gesture_id().is_some()
    }

    fn apply_pending(&mut self) {
        let cue = self.pending.remove(0);
        let timing = if let Some(mut field) = cue.field {
            // 段锚点已经由桌面播放时钟兑现，after_prev 仍由字段执行器处理。
            if matches!(field.at, Anchor::Seg(_)) {
                field.at = Anchor::Now;
            }
            field.has_epoch = false;
            let timing = (field.ttl_ms, f64::from(field.intensity));
            self.runtime.accept_cue(field, self.clock.now_ms());
            Some(timing)
        } else {
            self.start_preset(&cue.id, cue.intensity, cue.ttl_ms)
        };
        let Some((ttl_ms, intensity)) = timing else {
            self.ignored += 1;
            return;
        };
        self.applied += 1;
        self.last = Some(LastCue {
            id: cue.id.clone(), epoch: cue.epoch, sentence_seq: cue.sentence_seq,
            ttl_ms, intensity, at_ms: self.clock.now_ms(),
        });
        self.events.push(PresetEvent::Applied {
            id: cue.id, ttl_ms, intensity, epoch: cue.epoch, sentence_seq: cue.sentence_seq,
        });
    }

    pub fn revoke(&mut self, sink: &mut impl PresetSink) {
        self.runtime.revoke_all(sink);
        self.revoked += 1;
    }

    pub fn frame(&mut self, dt_ms: f64, sink: &mut impl PresetSink) {
        let audio = crate::audio::sentence_clock::audible_output();
        self.step(dt_ms, sink, audio, crate::audio::sentence_clock::current_playback());
    }

    #[cfg(test)]
    fn frame_at(
        &mut self,
        dt_ms: f64,
        sink: &mut impl PresetSink,
        _mouth: f32,
        playing: Option<(u64, u64)>,
        output: bool,
    ) {
        let position = self.clock.now_ms() + dt_ms;
        self.step(dt_ms, sink, output, playing.map(|key| (key, position)));
    }

    fn step(
        &mut self,
        dt_ms: f64,
        sink: &mut impl PresetSink,
        output: bool,
        playing: Option<((u64, u64), f64)>,
    ) {
        let playing = playing.filter(|((epoch, _), _)| {
            output && self.last_cue_epoch.is_none_or(|current| *epoch == current)
        });
        self.last_playing = playing.map(|(sentence, _)| sentence);
        let now = self.clock.advance(dt_ms, playing.map(|(_, ms)| ms));
        self.frames += 1;
        if let Some(front) = self.pending.first() {
            let seq = front.sentence_seq;
            let matches_playback = self.last_playing.is_some_and(|(_, sentence)| seq == Some(sentence));
            let on_wall = seq.is_none() || !output || seq.is_some_and(|s| self.silent_sentences.contains(&s))
                || (self.drained && self.last_playing.is_none());
            if matches_playback || (on_wall && now >= self.wall_next_at && self.last_playing.is_none()) {
                self.runtime.revoke_all(sink);
                while self.pending.first().is_some_and(|cue| cue.sentence_seq == seq) {
                    self.apply_pending();
                }
                if !matches_playback {
                    self.wall_next_at = now + 700.0;
                }
            } else if self.last_playing.is_some_and(|(_, sentence)| seq.is_some_and(|s| s < sentence)) {
                // 播放已经越过该句。旧动作不能插到下一句上。
                self.pending.remove(0);
                self.dropped += 1;
            }
        }
        let before = (self.face_id(), self.gesture_id());
        let frame = self.runtime.frame(self.clock.now_ms(), sink);
        self.writes = frame.writes;
        self.authored = frame.authored;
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

    pub(super) fn authored_frames(&self) -> Vec<ClipFrame> {
        self.authored
            .iter()
            .filter_map(|frame| {
                let (_, clip) = self.clips.get(frame.index)?;
                Some(ClipFrame {
                    serial: frame.serial,
                    clip: clip.clone(),
                    elapsed: (frame.elapsed_ms / 1000.0) as f32,
                    remaining: (frame.remaining_ms / 1000.0) as f32,
                    strength: frame.strength,
                })
            })
            .collect()
    }

    fn face_id(&self) -> Option<String> {
        self.runtime.active_id(Field::Expression).map(str::to_owned)
    }

    fn gesture_id(&self) -> Option<String> {
        self.runtime.active_id(Field::Head).or_else(|| self.runtime.active_id(Field::Body)).map(str::to_owned)
    }

    /// 取走待回执事件（渲染线程广播后清空）。
    pub fn take_events(&mut self) -> Vec<PresetEvent> {
        std::mem::take(&mut self.events)
    }

    /// 到点剩余毫秒（两槽取最晚；播放时钟）。
    pub fn remaining_ms(&self) -> Option<f64> {
        self.runtime.remaining_ms()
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
            "play_ms": self.clock.now_ms(),
            "clock_live": crate::audio::sentence_clock::clock_live(),
            "clock_domain": match self.clock.domain() { l2d_preset::preset::ClockDomain::Audio => "audio", _ => "wall" },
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
            "values": self.writes.iter().map(|w| (w.param.clone(), w.value)).collect::<std::collections::BTreeMap<_,_>>(),
            "authored": self.authored.iter().filter_map(|frame| {
                self.clips.get(frame.index).map(|(file, _)| json!({
                    "file": file,
                    "serial": frame.serial,
                    "elapsed_ms": frame.elapsed_ms,
                }))
            }).collect::<Vec<_>>(),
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
        self.0.set_director_parameter(id, value)
    }

    fn clear_override_param(&mut self, id: &str) -> bool {
        self.0.clear_director_parameter(id)
    }
}

/// 进程内单例：WS 泵投递 cue、渲染线程取 cue、HTTP 读诊断。
#[derive(Default)]
pub struct PresetBridge {
    queue: Mutex<Vec<RenderEvent>>,
    diag: Mutex<Option<Value>>,
}

#[derive(Debug, PartialEq)]
pub enum RenderEvent {
    Cue(Value),
    Lifecycle(LifecycleEvent),
}

impl PresetBridge {
    fn push(&self, event: RenderEvent) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() >= CUE_QUEUE_CAP {
            queue.remove(0);
        }
        queue.push(event);
    }

    pub fn take(&self) -> Vec<RenderEvent> {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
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

    pub fn performance_pending(&self) -> bool {
        let diag = self.diag.lock().unwrap_or_else(|e| e.into_inner());
        diag.as_ref().is_some_and(|state| {
            state["queued"].as_u64().unwrap_or_default() > 0
                || state["active_face"].is_string()
                || state["active_gesture"].is_string()
        })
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
        "action_cue" => bridge().push(RenderEvent::Cue(data.clone())),
        "user_line" => {
            if let Some(epoch) = data.get("epoch").and_then(Value::as_u64) {
                bridge().push(RenderEvent::Lifecycle(LifecycleEvent::TurnStarted(epoch)));
            }
        }
        "runtime_status" => {
            let event = data.get("event").and_then(Value::as_str);
            let epoch = data.get("epoch").and_then(Value::as_u64);
            match (event, epoch) {
                (Some("new_epoch"), Some(epoch)) => {
                    bridge().push(RenderEvent::Lifecycle(LifecycleEvent::NewEpoch(epoch)))
                }
                (Some("silent_sentence"), Some(epoch)) => {
                    if let Some(seq) = data.get("sentence_seq").and_then(Value::as_u64) {
                        bridge().push(RenderEvent::Lifecycle(LifecycleEvent::SilentSentence(epoch, seq)));
                    }
                }
                _ => {}
            }
        }
        "turn_state" => {
            if let Some(epoch) = data.get("epoch").and_then(Value::as_u64) {
                bridge().push(RenderEvent::Lifecycle(LifecycleEvent::VoiceEnded(epoch)));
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
        // 首帧可能是句首静音，但声卡已进入正确的句子。
        driver.frame_at(30.0, &mut sink, 0.0, Some((1, 3)), true);
        assert_eq!(driver.applied, 1);
        assert_eq!(driver.diag_json()["last"]["sentence_seq"], 3);
        // 有声 2.1 秒：到期放回。
        for _ in 0..21 {
            driver.frame_at(100.0, &mut sink, 0.2, Some((1, 3)), true);
        }
        assert!(driver.released >= 1, "ttl 按有声时长到点必须放回");
        assert_eq!(driver.diag_json()["active_face"], Value::Null);
    }

    #[test]
    fn empty_audio_starts_wall_clock_without_waiting_for_device() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(&cue_frame(smile_cue(3)), &mut sink);
        driver.on_lifecycle(LifecycleEvent::SilentSentence(1, 3), &mut sink);
        driver.frame_at(16.0, &mut sink, 0.0, None, true);
        assert_eq!(driver.applied, 1);
        assert_eq!(driver.diag_json()["clock_domain"], "wall");
    }

    #[test]
    fn muted_sentences_use_wall_clock_in_sentence_order() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(&cue_frame(smile_cue(3)), &mut sink);
        driver.on_action_cue(&cue_frame(smile_cue(1)), &mut sink);
        driver.frame_at(16.0, &mut sink, 0.0, None, false);
        assert_eq!(driver.diag_json()["last"]["sentence_seq"], 1);
        driver.frame_at(700.0, &mut sink, 0.0, None, false);
        assert_eq!(driver.diag_json()["last"]["sentence_seq"], 3);
    }

    /// 慢合成期间保持等待，直到本句开始。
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

    #[test]
    fn a_pause_in_speech_does_not_revoke_and_wall_finishes_release() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(&cue_frame(smile_cue(1)), &mut sink);
        driver.frame_at(16.0, &mut sink, 0.3, Some((1, 1)), true);
        driver.frame_at(600.0, &mut sink, 0.0, Some((1, 1)), true);
        assert_eq!(driver.diag_json()["active_face"], "smile");
        assert_eq!(driver.revoked, 0);
        for _ in 0..200 {
            driver.frame_at(16.0, &mut sink, 0.0, None, true);
        }
        assert_eq!(driver.diag_json()["active_face"], Value::Null);
        assert!(sink.values.is_empty());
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

    #[test]
    fn completed_turn_can_finish_an_unvoiced_sentence() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(&cue_frame_epoch(7, smile_cue(3)), &mut sink);
        driver.on_lifecycle(LifecycleEvent::VoiceEnded(7), &mut sink);
        driver.frame_at(16.0, &mut sink, 0.0, None, true);
        assert_eq!(driver.applied, 1);
    }

    #[test]
    fn unknown_id_is_ignored_and_v1_cue_uses_the_same_sink() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(
            &cue_frame(json!([
                {"sentence_seq": 1, "preset_id": "not_a_preset", "intensity": 1, "ttl_ms": 100},
                {"sentence_seq": 2, "field": "head", "id": "nod", "x": 0.0, "ttl_ms": 100}
            ])),
            &mut sink,
        );
        driver.frame_at(16.0, &mut sink, 0.2, Some((1, 1)), true);
        assert_eq!(driver.applied, 0);
        assert_eq!(driver.ignored, 1);
        assert!(sink.values.is_empty());
        driver.frame_at(16.0, &mut sink, 0.2, Some((1, 2)), true);
        assert_eq!(driver.applied, 1);
        assert!(sink.values.contains_key("ParamAngleX"));
    }

    #[test]
    fn bad_table_json_is_rejected_and_builtin_stays() {
        let mut driver = DesktopPresetDriver::new();
        assert!(driver.load_table_json("{not json").is_err());
        assert_eq!(driver.table_source(), "builtin");
    }

    #[test]
    fn forward_ws_frame_takes_cues_and_lifecycles() {
        bridge().take();
        forward_ws_frame(&json!({"type":"user_line","data":{"epoch":9}}));
        forward_ws_frame(&json!({"type":"action_cue","data":cue_frame_epoch(9,smile_cue(1))}));
        forward_ws_frame(&json!({"type":"runtime_status","data":{"event":"silent_sentence","epoch":9,"sentence_seq":1}}));
        assert!(matches!(bridge().take().as_slice(), [
            RenderEvent::Lifecycle(LifecycleEvent::TurnStarted(9)),
            RenderEvent::Cue(_),
            RenderEvent::Lifecycle(LifecycleEvent::SilentSentence(9, 1)),
        ]));
    }
}
