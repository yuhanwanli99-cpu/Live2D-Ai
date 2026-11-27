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
    table: &'static str,
    pub frames: u64,
    pub action_cues: u64,
    pub applied: u64,
    pub ignored: u64,
    pub revoked: u64,
    pub released: u64,
    last: Option<LastCue>,
    events: Vec<PresetEvent>,
}

impl Default for DesktopPresetDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopPresetDriver {
    /// 新驱动：内建预设表，时钟从 0 开始。
    pub fn new() -> Self {
        Self {
            runtime: PresetRuntime::default(),
            now_ms: 0.0,
            table: "builtin",
            frames: 0,
            action_cues: 0,
            applied: 0,
            ignored: 0,
            revoked: 0,
            released: 0,
            last: None,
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
    /// baseline:true 先整表放回（撤销），再按 cues 应用（基线里通常为空）。
    pub fn on_action_cue(&mut self, data: &Value, sink: &mut impl PresetSink) {
        self.action_cues += 1;
        if data.get("baseline").and_then(Value::as_bool) == Some(true) {
            self.revoke(sink);
        }
        let cues = data
            .get("cues")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for cue in &cues {
            self.on_cue(cue, sink);
        }
    }

    /// 应用一条 cue。未知 id / 非 legacy 形态都只计数，不动参数（静默降级）。
    fn on_cue(&mut self, cue: &Value, sink: &mut impl PresetSink) {
        if cue.get("field").is_some() {
            self.ignored += 1;
            tracing::debug!(target: "mod", "桌面动作预设跳过 v1 三字段 cue（M2 未接）");
            return;
        }
        let Some(id) = cue.get("preset_id").and_then(Value::as_str) else {
            self.ignored += 1;
            return;
        };
        let intensity = cue.get("intensity").and_then(Value::as_f64);
        let ttl_ms = cue.get("ttl_ms").and_then(Value::as_f64);
        let sentence_seq = cue.get("sentence_seq").and_then(Value::as_u64);
        let cmd = self
            .runtime
            .resolve(Some(id), intensity, ttl_ms, Some("action_cue"));
        if self.runtime.handle(cmd, self.now_ms, sink) {
            self.applied += 1;
            self.last = Some(LastCue {
                id: id.to_string(),
                sentence_seq,
                ttl_ms: ttl_ms.unwrap_or(0.0),
                intensity: intensity.unwrap_or(0.0),
                at_ms: self.now_ms,
            });
            self.events.push(PresetEvent::Applied {
                id: id.to_string(),
                ttl_ms: ttl_ms.unwrap_or(0.0),
                intensity: intensity.unwrap_or(0.0),
                sentence_seq,
            });
            tracing::info!(target: "mod", preset = %id, sentence_seq = ?sentence_seq, ttl_ms = ?ttl_ms, "桌面动作预设已应用");
        } else {
            self.ignored += 1;
            tracing::debug!(target: "mod", preset = %id, "桌面动作预设未知 id，忽略");
        }
    }

    /// 整表放回（baseline / 会话停止）。
    pub fn revoke(&mut self, sink: &mut impl PresetSink) {
        let cmd = self.runtime.resolve(
            Some(l2d_preset::preset::REVOKE_ID),
            None,
            None,
            Some("revoke"),
        );
        if self.runtime.handle(cmd, self.now_ms, sink) {
            self.revoked += 1;
            tracing::info!(target: "mod", "桌面动作预设整表放回");
        }
    }

    /// 每帧推进时钟、到期放回、把活动预设写进 final_override。
    ///
    /// dt_ms 由调用方按真实帧间隔传入。槽位从有到无即一次撤销完成，
    /// released 计数用于验收核对「动作撤销」。
    pub fn frame(&mut self, dt_ms: f64, sink: &mut impl PresetSink) {
        if dt_ms.is_finite() && dt_ms > 0.0 {
            self.now_ms += dt_ms;
        }
        self.frames += 1;
        let before = (self.face_id(), self.gesture_id());
        self.runtime.apply_frame(self.now_ms, sink);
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

    /// 到点剩余毫秒（两槽取最晚）。
    pub fn remaining_ms(&self) -> Option<f64> {
        self.runtime.remaining_ms(self.now_ms)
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
        assert_eq!(driver.applied, 1);
        assert_eq!(driver.diag_json()["active_face"], "smile");
        assert_eq!(driver.diag_json()["last"]["sentence_seq"], 3);

        driver.frame(16.0, &mut sink);
        assert!(
            !sink.values.is_empty(),
            "应用后第一帧必须写出 final_override"
        );
        let written_after_apply = sink.values.len();

        driver.frame(120.0, &mut sink);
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
        assert_eq!(driver.diag_json()["active_gesture"], "nod");
        driver.frame(16.0, &mut sink);
        assert!(!sink.values.is_empty());
        // 到期后先走放回段：参数还在但逐步收到 0，放回走满才清槽。
        driver.frame(100.0, &mut sink);
        assert_eq!(
            driver.diag_json()["active_gesture"],
            "nod",
            "放回途中仍占槽"
        );
        let mut guard = 0;
        while driver.diag_json()["active_gesture"] != Value::Null && guard < 40 {
            driver.frame(16.0, &mut sink);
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
        driver.frame(16.0, &mut sink);
        driver.on_action_cue(
            &json!({"baseline": true, "reason": "stop", "cues": []}),
            &mut sink,
        );
        assert_eq!(driver.revoked, 1);
        for _ in 0..40 {
            driver.frame(16.0, &mut sink);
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
        assert_eq!(driver.applied, 0);
        assert_eq!(driver.ignored, 2);
        driver.frame(16.0, &mut sink);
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
