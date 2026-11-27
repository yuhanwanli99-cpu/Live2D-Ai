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
        sentence_seq: Option<u64>,
    },
    /// 槽位撤销完成（preset-expired）。
    Expired { id: String },
}

/// 最近一条应用成功的 cue（诊断用）。
#[derive(Debug, Clone, PartialEq)]
pub struct LastCue {
    pub id: String,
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
    sentence_seq: Option<u64>,
    queued_at_wall_ms: f64,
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
    /// **时钟纪律（2026-11-28 验收修复）**：cue 只入队，不在这里应用。
    /// 应用时机 = 该句音频在声卡上首次出现非零电平（与口型同一路时钟）。
    pub fn on_action_cue(&mut self, data: &Value, sink: &mut impl PresetSink) {
        self.action_cues += 1;
        if data.get("baseline").and_then(Value::as_bool) == Some(true) {
            self.pending.clear();
            self.revoke(sink);
        }
        let cues = data
            .get("cues")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for cue in &cues {
            self.enqueue_cue(cue);
        }
    }

    /// cue 先做 legacy 形态校验并入队；未知 id 等到真正应用时再计 ignored。
    fn enqueue_cue(&mut self, cue: &Value) {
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
            sentence_seq: cue.get("sentence_seq").and_then(Value::as_u64),
            queued_at_wall_ms: self.now_ms,
        });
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
                sentence_seq: cue.sentence_seq,
                ttl_ms: cue.ttl_ms.unwrap_or(0.0),
                intensity: cue.intensity.unwrap_or(0.0),
                at_ms: self.play_ms,
            });
            self.events.push(PresetEvent::Applied {
                id: cue.id.clone(),
                ttl_ms: cue.ttl_ms.unwrap_or(0.0),
                intensity: cue.intensity.unwrap_or(0.0),
                sentence_seq: cue.sentence_seq,
            });
            tracing::info!(
                target: "mod",
                preset = %cue.id,
                sentence_seq = ?cue.sentence_seq,
                ttl_ms = ?cue.ttl_ms,
                play_ms = self.play_ms,
                "桌面动作预设已应用（播放时钟）"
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

    /// 每帧推进**播放时钟**：只有声卡真的在出声（published_mouth > 阈值）才
    /// 前进，TTL 与放回都按这个时钟走，动作才会和口型/声音同拍。
    ///
    /// 兜底：cue 入队后 15 秒仍没有可读输出（无音频/静音兜底/浏览器输出）时，
    /// 改用墙钟推进，保证动作仍可见（不改变有声路径的对齐语义）。
    pub fn frame(&mut self, dt_ms: f64, sink: &mut impl PresetSink) {
        let mouth = super::render_stream::published_mouth();
        self.step(dt_ms, sink, mouth);
    }

    /// 生产帧循环调用；测试用注入电平（不碰进程级原子量，避免并行测试互扰）。
    #[cfg(test)]
    fn frame_at_mouth(&mut self, dt_ms: f64, sink: &mut impl PresetSink, mouth: f32) {
        self.step(dt_ms, sink, mouth);
    }

    fn step(&mut self, dt_ms: f64, sink: &mut impl PresetSink, mouth: f32) {
        let dt = if dt_ms.is_finite() && dt_ms > 0.0 {
            dt_ms
        } else {
            0.0
        };
        self.now_ms += dt;
        self.frames += 1;
        let audible = mouth > 0.01;
        if audible {
            self.play_ms += dt;
            self.silent_ms = 0.0;
            self.audible_seen = true;
        } else {
            self.silent_ms += dt;
        }
        if !self.has_active() && !self.pending.is_empty() {
            let waited = self.now_ms - self.pending[0].queued_at_wall_ms;
            if audible {
                self.apply_pending(sink);
            } else if waited >= 15000.0 {
                self.fallback_clock = true;
                self.play_ms += dt;
                self.apply_pending(sink);
            }
        }
        if self.fallback_clock && !audible {
            self.play_ms += dt;
        }
        // 没有在播（也不在等第一声）时，用墙钟推进播放时钟：让放回段能走完。
        // 等第一声期间（cue 已入队、槽为空）不推进，保证 at_ms 从播放起点算。
        if !audible && !self.audible_seen && (self.has_active() || self.pending.is_empty()) {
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
            "play_ms": self.play_ms,
            "active_face": self.face_id(),
            "active_gesture": self.gesture_id(),
            "remaining_ms": self.remaining_ms(),
            "last": self.last.as_ref().map(|last| json!({
                "id": last.id,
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

    /// 渲染线程每帧取走全部待处理 cue。
    pub fn take_action_cues(&self) -> Vec<Value> {
        let mut queue = self.cues.lock().unwrap_or_else(|e| e.into_inner());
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

/// WS 投影出的 action_cue 帧 → 投递给桌面渲染。其他帧型忽略。
///
/// 这是桌面渲染与 WS 广播的唯一接头：app_event_to_ws_frame 的输出与 baseline
/// 直接广播的帧都走这里，不新增帧型、不改既有 wire。
pub fn forward_ws_frame(frame: &Value) {
    if frame.get("type").and_then(Value::as_str) != Some("action_cue") {
        return;
    }
    if let Some(data) = frame.get("data") {
        bridge().push_action_cue(data.clone());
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

    fn cue_frame(cues: Value) -> Value {
        json!({"epoch": 1, "covers_upto_seq": 0, "cues": cues})
    }

    /// 动作不抢跑：静音期间只入队，第一次可读输出才应用。
    #[test]
    fn cue_waits_for_audible_playback() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(
            &cue_frame(
                json!([{"sentence_seq": 3, "preset_id": "smile", "intensity": 1, "ttl_ms": 2000}]),
            ),
            &mut sink,
        );
        // 2 秒静音（TTS 合成期 + 等待播放）：必须还没应用。
        for _ in 0..20 {
            driver.frame_at_mouth(100.0, &mut sink, 0.0);
        }
        assert_eq!(driver.applied, 0, "有声音之前不能应用动作");
        assert_eq!(driver.diag_json()["queued"], 1);
        // 第一次非零电平：应用，且 play_ms 就是这一刻。
        driver.frame_at_mouth(16.0, &mut sink, 0.2);
        assert_eq!(driver.applied, 1);
        assert_eq!(driver.diag_json()["active_face"], "smile");
        let at = driver.diag_json()["last"]["at_ms"].as_f64().unwrap_or(-1.0);
        assert!(
            (0.0..100.0).contains(&at),
            "应用时刻应落在播放时钟起点附近: {at}"
        );
        // 有声 2.1 秒：到期放回。
        for _ in 0..21 {
            driver.frame_at_mouth(100.0, &mut sink, 0.2);
        }
        assert!(driver.released >= 1, "ttl 按有声时长到点必须放回");
        assert_eq!(driver.diag_json()["active_face"], Value::Null);
    }

    /// 有声后停播：静音 500ms 内放回，不赖到下一句。
    #[test]
    fn silence_after_voice_revokes() {
        let mut driver = DesktopPresetDriver::new();
        let mut sink = RecordingSink::default();
        driver.on_action_cue(
            &cue_frame(
                json!([{"sentence_seq": 1, "preset_id": "nod", "intensity": 1, "ttl_ms": 10000}]),
            ),
            &mut sink,
        );
        driver.frame_at_mouth(16.0, &mut sink, 0.3);
        assert_eq!(driver.diag_json()["active_gesture"], "nod");
        let mut guard = 0;
        while driver.diag_json()["active_gesture"] != Value::Null && guard < 1000 {
            driver.frame_at_mouth(16.0, &mut sink, 0.0);
            guard += 1;
        }
        assert_eq!(
            driver.diag_json()["active_gesture"],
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
        driver.frame_at_mouth(16.0, &mut sink, 0.2);
        assert_eq!(driver.applied, 1);
        assert_eq!(driver.diag_json()["active_face"], "smile");
        assert_eq!(driver.diag_json()["last"]["sentence_seq"], 3);
        assert!(!sink.values.is_empty(), "应用后必须写出 final_override");
        let written_after_apply = sink.values.len();
        for _ in 0..30 {
            driver.frame_at_mouth(16.0, &mut sink, 0.2);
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
        driver.frame_at_mouth(16.0, &mut sink, 0.2);
        assert_eq!(driver.diag_json()["active_gesture"], "nod");
        assert!(!sink.values.is_empty());
        let mut guard = 0;
        while driver.diag_json()["active_gesture"] != Value::Null && guard < 60 {
            driver.frame_at_mouth(16.0, &mut sink, 0.2);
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
        driver.frame_at_mouth(16.0, &mut sink, 0.2);
        driver.on_action_cue(
            &json!({"baseline": true, "reason": "stop", "cues": []}),
            &mut sink,
        );
        assert_eq!(driver.revoked, 1);
        for _ in 0..240 {
            driver.frame_at_mouth(16.0, &mut sink, 0.0);
        }
        assert_eq!(driver.diag_json()["active_face"], Value::Null);
        assert_eq!(sink.values.len(), 0);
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
        driver.frame_at_mouth(16.0, &mut sink, 0.2);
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
    fn forward_ws_frame_only_takes_action_cue() {
        bridge().take_action_cues();
        forward_ws_frame(&json!({"type": "text_delta", "data": {"text": "x"}}));
        assert!(bridge().take_action_cues().is_empty());
        forward_ws_frame(&json!({"type": "action_cue", "data": cue_frame(json!([]))}));
        let got = bridge().take_action_cues();
        assert_eq!(got.len(), 1);
    }
}
