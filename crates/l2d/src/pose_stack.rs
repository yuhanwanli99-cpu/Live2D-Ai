//! 姿态分层栈（纯逻辑、无 GPU）：base < idle < input < physics < final_override。
//!
//! 旧实现把 idle 驱动与外部输入全部合并进**一个持久的物理工作姿态**，
//! 每帧再被用户姿态覆盖——后果是：
//! 1. idle 值写进累积态后，会被任何曾经设置过同键的用户值永久压制
//!    （idle 被后续 update 覆盖）；
//! 2. `clear_parameter` 无法撤销已并入累积态的旧值（撤销不传播）。
//!
//! 本模块把各层拆开、每帧从独立层**重新合成最终姿态**，按固定优先级覆盖：
//!
//! | 层 | 写入方 | 优先级 |
//! |---|---|---|
//! | base | 模型清单默认值（空层，缺省即默认） | 0（最低） |
//! | idle | 内建待机驱动（呼吸正弦 / 摆头），每帧整体重算 | 1 |
//! | input | [`PoseStack::set_parameter`]，[`PoseStack::clear_parameter`] 可撤销 | 2 |
//! | physics | 物理引擎输出（消费 idle+input+final_override 作为输入信号） | 3 |
//! | final_override | [`PoseStack::override_parameter`]，最高优先级覆盖 | 4 |
//!
//! 物理引擎是唯一的**有状态层**：其工作姿态跨帧保留上一帧输出
//! （摆动/弹簧需要连续性），但每帧先被「idle+input」信号刷新输入侧，
//! 因此撤销/覆盖都能正确传播。其余层全部无状态合成。

use std::{collections::BTreeMap, fmt, sync::Arc};

use ayagami::{meta, physics, pose};

use crate::asset::ParamBinder;
use crate::model::{LoadedModel, ModelHandle};
use crate::pose_parts::PartLayer;

mod authored_pose;
use authored_pose::AuthoredPose;
pub use authored_pose::{Clip, ClipFrame};

/// 呼吸参数 ID（上游 demo 同款 idle 驱动；模型没有该参数时自动跳过）。
pub const BREATH_PARAM: &str = "ParamBreath";
/// 头部摆动参数 ID（给物理一个可见输入；缺失时跳过）。
pub const ANGLE_Z_PARAM: &str = "ParamAngleZ";

/// 手势占槽时，待机摆头**让开**的追平时间（秒）：目标 `0 → 1` 用 200ms。
pub const SWAY_SUPPRESS_ATTACK_S: f32 = 0.200;
/// 手势结束后摆头**缓回**的追平时间（秒）：目标 `1 → 0` 用 350ms。
pub const SWAY_SUPPRESS_RELEASE_S: f32 = 0.350;

/// 非法 dt：非有限（NaN / ±Inf）或 <= 0。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InvalidDt(pub f32);

impl fmt::Display for InvalidDt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "非法 dt `{}`（必须为有限且 > 0）", self.0)
    }
}

impl std::error::Error for InvalidDt {}

/// 姿态栈构建错误。
#[derive(Debug)]
#[non_exhaustive]
pub enum PoseStackError {
    /// physics3.json 解析失败。
    PhysicsJson(String),
    /// pose3.json 解析失败（0.5.0 rc.4）。
    PoseJson(String),
}

impl fmt::Display for PoseStackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PhysicsJson(e) => write!(f, "physics3.json 解析失败: {e}"),
            Self::PoseJson(e) => write!(f, "pose3.json 解析失败: {e}"),
        }
    }
}

impl std::error::Error for PoseStackError {}

/// 姿态分层栈：无 GPU 纯逻辑，可独立测试（合成参数表即可构建）。
#[derive(Clone, Copy)]
pub enum DirectorBlend { Offset(f32), EyeRatio, Expression }

struct DirectorParam {
    blend: DirectorBlend,
    current: f32,
    velocity: f32,
    target: Option<f32>,
}

pub struct PoseStack {
    map: Arc<pose::PoseMap>,
    /// input 层：外部显式输入（set/clear_parameter）。
    input: pose::Pose,
    /// physics 层工作姿态（有状态：跨帧保留物理输出连续性）。
    physics_work: pose::Pose,
    /// final_override 层：最高优先级覆盖。
    final_override: pose::Pose,
    director: BTreeMap<String, DirectorParam>,
    director_inputs: BTreeMap<String, String>,
    director_pose: pose::Pose,
    authored: AuthoredPose,
    lips: pose::Pose,
    blink_ids: Vec<String>,
    /// 最近一次 update 重算出的 idle 层（finalize 用；初始为空 = 全默认）。
    latest_idle: pose::Pose,
    /// pose3 part 层（0.5.0 rc.4；空层 = 模型没有 pose3，不干预任何 part）。
    parts: PartLayer,
    engine: Option<physics::PhysicsEngine>,
    breath_range: Option<(f32, f32)>,
    breath_key: pose::Key<'static>,
    angle_key: pose::Key<'static>,
    has_angle_z: bool,
    /// idle 开关（默认 true）：false 时 **idle 层整体停写**——不写呼吸正弦，
    /// 也不写 `ParamAngleZ` 的 ±3° 摆头。`IdleState` / `apply_idle_life` 共用同一开关。
    idle_enabled: bool,
    /// 摆头抑制的**当前值**（0 = 全幅摆头，1 = 完全让开）。
    ///
    /// 只作用在 idle 层的 `ParamAngleZ` 摆头上（呼吸正弦照写）。手势占槽时
    /// 追向 1（[SWAY_SUPPRESS_ATTACK_S]），手势结束后追回 0
    /// （[SWAY_SUPPRESS_RELEASE_S]）；`elapsed` 不动，松手后相位接着走。
    sway_suppress: f32,
    /// 摆头抑制的**目标值**（0 / 1；由渲染面按手势槽占位与否写入）。
    sway_suppress_target: f32,
    elapsed: f32,
}

impl PoseStack {
    /// 从既有参数描述表构建（无物理引擎；测试可注入合成表）。
    pub fn from_pose_map(map: Arc<pose::PoseMap>) -> Self {
        let empty = pose::Pose::with_map(Arc::clone(&map));
        let breath_range = map
            .get(&pose::Key::param(BREATH_PARAM))
            .map(|(_, d)| (d.min, d.max));
        let has_angle_z = map.has_key(&pose::Key::param(ANGLE_Z_PARAM));
        // 先建 part 层（要用 map），再移交 map 所有权。
        let parts = PartLayer::empty(Arc::clone(&map));
        Self {
            map,
            input: empty.clone(),
            physics_work: empty.clone(),
            final_override: empty.clone(),
            director: BTreeMap::new(),
            director_inputs: BTreeMap::new(),
            director_pose: empty.clone(),
            authored: AuthoredPose::default(),
            lips: empty.clone(),
            blink_ids: Vec::new(),
            latest_idle: empty,
            parts,
            engine: None,
            breath_range,
            breath_key: pose::Key::param(BREATH_PARAM),
            angle_key: pose::Key::param(ANGLE_Z_PARAM),
            has_angle_z,
            idle_enabled: true,
            sway_suppress: 0.0,
            sway_suppress_target: 0.0,
            elapsed: 0.0,
        }
    }

    /// 从运行时句柄构建（无物理引擎）。
    pub fn new(handle: &ModelHandle) -> Self {
        Self::from_pose_map(handle.pose_map())
    }

    /// 从绑定的 [`LoadedModel`] 构建：有 physics3.json 时一并挂接物理引擎
    /// 并做确定性 settle（与 bakeoff 验证的初始化序列一致）。
    pub fn from_loaded_model(loaded: &LoadedModel) -> Result<Self, PoseStackError> {
        let mut stack = Self::new(loaded.handle());
        if let Some(bytes) = loaded.package().physics_json() {
            stack.attach_physics_json(bytes)?;
        }
        // 0.5.0 rc.4：model3 `Pose` 声明了 pose3 就挂 part 层（声明即严格解析）。
        if let Some(bytes) = loaded.package().pose3_json() {
            stack.attach_pose_json(bytes)?;
        }
        Ok(stack)
    }

    /// 把 idle 内部驱动的呼吸 / 摆头参数改绑到模型实际 id（0.5.0 rc.1）。
    ///
    /// 语义名 `ParamBreath` / `ParamAngleZ` 经 [`ParamBinder`] 解析成该模型
    /// 真实存在的 id（大写 `PARAM_*` 的旧样本由此恢复呼吸与摆头）；解析不到
    /// （模型没有该参数 / adapter 显式禁用）→ 本层不写。只影响**内部 idle 层**，
    /// public 写参数入口不放解析逻辑（那是
    /// [`crate::renderer::ModelRendererCore`] 的职责）。
    ///
    /// 装载成功路径由 [`crate::renderer::ModelRendererCore::load_model`] 调用；
    /// 合成参数表（测试 / 无模型路径）不调用它即保持原标准名行为。
    pub fn bind_idle_params(&mut self, binder: &ParamBinder) {
        // 解析不到（模型没有该参数 / adapter 显式禁用）→ 本层不写：
        // 「模型没有」与 0.4.x 的「按标准名写但缺 id 静默 false」观察等价；
        // 「禁用」则必须真的不写（回落标准名反而会把值写进去）。
        match binder.resolve(BREATH_PARAM) {
            Some(id) => {
                self.breath_key = pose::Key::from_param(id.to_owned());
                self.breath_range = self.map.get(&self.breath_key).map(|(_, d)| (d.min, d.max));
            }
            None => {
                self.breath_key = pose::Key::param(BREATH_PARAM);
                self.breath_range = None;
            }
        }
        match binder.resolve(ANGLE_Z_PARAM) {
            Some(id) => {
                let input = self.director_inputs.get(id).map(String::as_str).unwrap_or(id);
                self.angle_key = pose::Key::from_param(input.to_owned());
                self.has_angle_z = self.map.has_key(&self.angle_key);
            }
            None => {
                self.angle_key = pose::Key::param(ANGLE_Z_PARAM);
                self.has_angle_z = false;
            }
        }
    }

    /// 从 physics3.json 字节挂接物理引擎并做确定性 settle
    /// （[`Self::from_loaded_model`] 内部同样走此路径；合成参数表亦可注入）。
    pub fn attach_physics_json(&mut self, json: &[u8]) -> Result<(), PoseStackError> {
        let setting: meta::Physics3 =
            serde_json::from_slice(json).map_err(|e| PoseStackError::PhysicsJson(e.to_string()))?;
        // 有些模型把头身角度全交给物理输出。把动作送给该物理组的角度输入。
        // 多个物理组同时驱动同一关节时，不猜测该选哪一组。
        let mut routes = BTreeMap::<String, Option<String>>::new();
        for group in &setting.physics_settings {
            for out in group.output.iter().filter(|out| out.weight >= 99.9) {
                let id = &out.destination.id;
                let axis = ["ParamAngle", "ParamBodyAngle", "PARAM_ANGLE_", "PARAM_BODY_ANGLE_"]
                    .iter().any(|prefix| id.strip_prefix(prefix).is_some_and(|s| matches!(s, "X"|"Y"|"Z")));
                if !axis { continue; }
                let input = group.input.iter().filter(|input| {
                    input.input_type == meta::PhysicsType::Angle && input.weight > 0.0
                        && input.source.id != *id
                        && !input.source.id.to_ascii_lowercase().contains("breath")
                        && self.map.has_key(&pose::Key::param(&input.source.id))
                }).max_by(|a,b| a.weight.total_cmp(&b.weight));
                let source = input.map(|input| input.source.id.clone());
                routes.entry(id.clone()).and_modify(|old| *old = None).or_insert(source);
            }
        }
        self.director_inputs = routes.into_iter().filter_map(|(id, source)| source.map(|source| (id,source))).collect();
        let mut engine =
            physics::PhysicsEngine::new(setting, physics::PhysicsOptions::compatible(None));
        engine.settle(&self.physics_work);
        self.engine = Some(engine);
        Ok(())
    }

    /// 是否已挂接物理引擎。
    pub fn has_physics(&self) -> bool {
        self.engine.is_some()
    }

    /// 从 pose3.json 字节构建 part 层（0.5.0 rc.4；[`Self::from_loaded_model`] 已自动调用）。
    ///
    /// 解析失败 → [`PoseStackError::PoseJson`] 且**状态不变**（旧 part 层保留）；
    /// 成功则整份替换 part 层。part 选择规则见 [`PartLayer::from_pose_groups`]。
    pub fn attach_pose_json(&mut self, json: &[u8]) -> Result<(), PoseStackError> {
        let groups = crate::asset::pose3::PoseGroups::from_json(json)
            .map_err(|e| PoseStackError::PoseJson(e.to_string()))?;
        self.parts = PartLayer::from_pose_groups(&self.map, &groups);
        Ok(())
    }

    /// pose3 part 层是否生效（false = 模型没有 pose3，或没有一个 part id 命中模型）。
    pub fn has_pose_layer(&self) -> bool {
        self.parts.has_layer()
    }

    /// pose3 诊断：`(生效组数, 可见 part 数, 隐藏 part 数)`。
    pub fn pose_part_counts(&self) -> (usize, usize, usize) {
        let (visible, hidden) = self.parts.counts();
        (self.parts.group_count(), visible, hidden)
    }

    /// 观测：某 part 当前合成不透明度（模型没有该 part → `None`）。
    pub fn get_part_opacity(&self, id: &str) -> Option<f32> {
        self.finalize().get_flattened(&pose::Key::part(id))
    }

    /// 已推进的模拟时间（秒）。
    pub fn elapsed(&self) -> f32 {
        self.elapsed
    }

    /// 待机开关（默认 `true`）。false 时下一帧起 idle 层不再写呼吸正弦与
    /// `ParamAngleZ` 的 ±3° 摆头（与前端「待机小动作」同开关）。
    pub fn set_idle_enabled(&mut self, enabled: bool) {
        self.idle_enabled = enabled;
    }

    /// 当前待机开关。
    pub fn idle_enabled(&self) -> bool {
        self.idle_enabled
    }

    /// 设置摆头抑制的**目标**（`true` = 手势占槽 → 让开）。
    ///
    /// 实际值由 [Self::update] 用本帧 `dt` 追向目标：`0 → 1` 用
    /// [SWAY_SUPPRESS_ATTACK_S]，`1 → 0` 用 [SWAY_SUPPRESS_RELEASE_S]。
    /// 只影响 idle 层的 `ParamAngleZ` 摆头——呼吸正弦不受影响。
    pub fn set_idle_sway_suppressed(&mut self, suppressed: bool) {
        self.sway_suppress_target = if suppressed { 1.0 } else { 0.0 };
    }

    /// 当前摆头抑制值（0 = 全幅摆头，1 = 完全让开）。
    pub fn idle_sway_suppress(&self) -> f32 {
        self.sway_suppress
    }

    /// 向 **input 层**写入参数（优先级高于 idle、低于 physics/final_override）。
    ///
    /// 模型没有该参数时返回 `false` 且状态不变。
    pub fn set_parameter(&mut self, id: &str, value: f32) -> bool {
        Self::write_param(&mut self.input, id, value)
    }

    /// 撤销 **input 层**参数（下一帧起不再生效；返回是否有值被移除）。
    pub fn clear_parameter(&mut self, id: &str) -> bool {
        let key = pose::Key::param(id);
        let had = self.input.has_value(&key);
        self.input.unset(&key);
        had
    }

    pub(crate) fn bind_authored_groups(&mut self, eyes: &[String], mouths: &[String]) {
        self.authored.bind(eyes, mouths);
    }

    pub(crate) fn set_authored_frames(&mut self, frames: Vec<ClipFrame>) {
        self.authored.set_frames(frames);
    }

    pub(crate) fn has_authored_target(&self, part: bool, id: &str) -> bool {
        let key = if part {
            pose::Key::part(id)
        } else {
            pose::Key::param(id)
        };
        self.map.has_key(&key)
    }

    pub fn enable_blink(&mut self, ids: &[String]) {
        self.blink_ids = ids.to_vec();
    }

    pub fn set_lip_parameter(&mut self, id: &str, value: f32) {
        let key = pose::Key::param(id);
        if let Some((_, desc)) = self.map.get(&key) {
            self.lips.set(&key, value.clamp(desc.min, desc.max));
        }
    }

    /// 导演的值以零为中性。眼睛的值表示相对待机开合的变化比例。
    pub fn set_director_parameter(&mut self, id: &str, blend: DirectorBlend, value: f32) -> bool {
        let key = pose::Key::param(id);
        if !value.is_finite() || !self.map.has_key(&key) || self.lips.has_value(&key) {
            return false;
        }
        if let Some(param) = self.director.get_mut(id) {
            param.target = Some(value);
        } else {
            self.director.insert(id.to_owned(), DirectorParam { blend, target: Some(value), current: 0.0, velocity: 0.0 });
        }
        true
    }

    pub fn clear_director_parameter(&mut self, id: &str) -> bool {
        let Some(param) = self.director.get_mut(id) else { return false };
        param.target.take().is_some()
    }

    /// 向 **final_override 层**写入最高优先级覆盖（压过 idle/input/physics）。
    ///
    /// 模型没有该参数时返回 `false` 且状态不变。
    pub fn override_parameter(&mut self, id: &str, value: f32) -> bool {
        Self::write_param(&mut self.final_override, id, value)
    }

    /// 撤销 **final_override 层**参数（返回是否有值被移除）。
    pub fn clear_override_parameter(&mut self, id: &str) -> bool {
        let key = pose::Key::param(id);
        let had = self.final_override.has_value(&key);
        self.final_override.unset(&key);
        had
    }

    /// 推进一个固定步：重算 idle 层 → 物理步进 → 合成最新最终姿态。
    ///
    /// `dt` 必须为有限且 > 0，否则返回 [`InvalidDt`] 且**任何状态都不变**
    /// （包括模拟时钟）。推荐 [`crate::renderer::FIXED_DT_60HZ`]。
    pub fn update(&mut self, dt: f32) -> Result<(), InvalidDt> {
        if !(dt.is_finite() && dt > 0.0) {
            return Err(InvalidDt(dt));
        }
        self.authored.advance(dt);
        let time = self.elapsed;
        self.elapsed += dt;

        // ---- 摆头抑制：用本帧 dt 线性追向目标（不碰 elapsed，相位不断）----
        // 手势占槽 → 0→1（200ms 追满）；手势结束 → 1→0（350ms 缓回）。
        let target = self.sway_suppress_target;
        if target > self.sway_suppress {
            self.sway_suppress = (self.sway_suppress + dt / SWAY_SUPPRESS_ATTACK_S).min(target);
        } else if target < self.sway_suppress {
            self.sway_suppress = (self.sway_suppress - dt / SWAY_SUPPRESS_RELEASE_S).max(target);
        }

        // ---- idle 层：每帧从零重算（独立层，不再被其他层的历史值污染）----
        // `idle_enabled == false` 时整层停写：呼吸/摆头都回到 base 默认值。
        let mut idle = pose::Pose::with_map(Arc::clone(&self.map));
        if self.idle_enabled {
            if let Some((min, max)) = self.breath_range {
                let v =
                    ((time / 2.0 * std::f32::consts::PI).cos() / -2.0 + 0.5) * (max - min) + min;
                idle.set(&self.breath_key, v);
            }
            if self.has_angle_z {
                // P3.1 修复：i32 截断会让正弦在峰值（导数≈0）处连续多帧停在同
                // 一整数再跳变——表现为"摆到最左/最右卡一下"。改为连续 f32；
                // 幅度 15°→3°（轻微摇晃，py 版生命体征同级），周期放慢一倍。
                //
                // 2026-10-14：手势占槽时按 (1 - 抑制) 让开（抑制追到 1 = 完全
                // 不摆头），手势结束后缓回；呼吸正弦**不乘**这个系数。
                let wave =
                    (time * std::f32::consts::PI / 2.0).sin() * 3.0 * (1.0 - self.sway_suppress);
                idle.set(&self.angle_key, wave);
            }
        }

        if self.idle_enabled && !self.blink_ids.is_empty() {
            let phase = time.rem_euclid(4.17);
            let open = if phase < 3.90 {
                1.0
            } else if phase < 3.975 {
                1.0 - (phase - 3.90) / 0.075
            } else {
                (phase - 3.975) / 0.195
            }.clamp(0.0, 1.0);
            for id in &self.blink_ids {
                let key = pose::Key::param(id);
                if let Some((_, desc)) = self.map.get(&key) {
                    idle.set(&key, desc.min + (desc.default - desc.min) * open);
                }
            }
        }

        let mut signal = idle.clone();
        signal.update(&self.input);
        self.director_pose = pose::Pose::with_map(Arc::clone(&self.map));
        let step = dt.min(0.05);
        let rate = 23.0;
        let decay = (-rate * step).exp();
        self.director.retain(|id, channel| {
            let goal = channel.target.unwrap_or(0.0);
            let offset = channel.current - goal;
            let coupled = channel.velocity + rate * offset;
            channel.current = goal + (offset + coupled * step) * decay;
            channel.velocity = (channel.velocity - rate * coupled * step) * decay;
            if channel.target.is_none() && channel.current.abs() < 0.0005 && channel.velocity.abs() < 0.01 {
                return false;
            }
            let routed = self.director_inputs.get(id).map(String::as_str).unwrap_or(id);
            let key = pose::Key::param(routed);
            let Some((_, desc)) = self.map.get(&key) else { return false };
            if self.lips.has_value(&key) { return false }
            let base = signal.get_flattened(&key).unwrap_or(desc.default);
            let span = |n: f32| if n >= 0.0 { desc.max - desc.default } else { desc.default - desc.min };
            let amount = channel.current;
            let value = match channel.blend {
                DirectorBlend::Offset(reference) => base + amount / reference * span(amount),
                DirectorBlend::EyeRatio => desc.min + (base - desc.min) * (1.0 + amount).max(0.0),
                DirectorBlend::Expression => base + amount * span(amount),
            };
            self.director_pose.set(&key, value.clamp(desc.min, desc.max));
            true
        });
        if let Some(engine) = self.engine.as_mut() {
            signal.update(&self.director_pose);
            self.authored.apply(&mut signal);
            signal.update(&self.final_override);
            signal.update(&self.lips);
            for key in engine.output_key_set() {
                if !signal.has_value(key) && let Some(value) = self.physics_work.get(key) {
                    signal.set_value(key, *value);
                }
            }
            engine.update(&mut signal, dt);
            self.physics_work = signal;
        }

        self.latest_idle = idle;
        Ok(())
    }

    /// 合成当前最终姿态：base ← part(pose3) ← idle ← input ← physics ← final_override。
    pub fn finalize(&self) -> pose::Pose {
        let mut out = pose::Pose::with_map(Arc::clone(&self.map)); // base：全默认
        out.update(self.parts.values()); // part：pose3 组选中的 part 不透明度
        out.update(&self.latest_idle); // idle
        out.update(&self.input); // input
        out.update(&self.director_pose);
        self.authored.apply(&mut out);
        if let Some(engine) = &self.engine {
            for key in engine.output_key_set() {
                if let Some(value) = self.physics_work.get(key) {
                    out.set_value(key, *value);
                }
            }
        }
        out.update(&self.final_override); // 调试或外部显式覆盖
        out.update(&self.lips);
        out
    }

    /// 观测：某参数当前合成值（flatten 到默认值口径；模型无该参数时 `None`）。
    pub fn get_parameter(&self, id: &str) -> Option<f32> {
        self.finalize().get_flattened(&pose::Key::param(id))
    }

    /// 观测：input 层是否持有该参数值。
    pub fn has_input_value(&self, id: &str) -> bool {
        self.input.has_value(&pose::Key::param(id))
    }

    /// 观测：final_override 层是否持有该参数值。
    pub fn has_override_value(&self, id: &str) -> bool {
        self.final_override.has_value(&pose::Key::param(id))
    }

    /// 向指定层写入参数；模型（层共享参数表）没有该参数时返回 `false`。
    fn write_param(layer: &mut pose::Pose, id: &str, value: f32) -> bool {
        let key = pose::Key::param(id);
        if !layer.has_key(&key) {
            return false;
        }
        layer.set(&key, value);
        true
    }
}

impl fmt::Debug for PoseStack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PoseStack")
            .field("has_physics", &self.engine.is_some())
            .field("elapsed", &self.elapsed)
            .field("breath", &self.breath_range.is_some())
            .field("angle_z", &self.has_angle_z)
            .field("pose_layer", &self.parts.has_layer())
            .field("idle_enabled", &self.idle_enabled)
            .field("sway_suppress", &self.sway_suppress)
            .field("sway_suppress_target", &self.sway_suppress_target)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::FIXED_DT_60HZ;
    use ayagami::pose::Descriptor;

    /// 合成参数表：呼吸 + 摆头 + 一个普通参数（默认 0，范围 [-10,10]）。
    fn synthetic_map(with_breath: bool, with_angle_z: bool) -> Arc<pose::PoseMap> {
        let mut map = pose::PoseMap::new();
        let mut uid = 0_u64;
        let mut add = |map: &mut pose::PoseMap, id: &str, min: f32, max: f32, default: f32| {
            uid += 1;
            map.add(Descriptor {
                key: pose::Key::from_param(id.to_owned()),
                uid,
                name: None,
                min,
                max,
                default,
            });
        };
        if with_breath {
            add(&mut map, BREATH_PARAM, 0.0, 1.0, 0.0);
        }
        if with_angle_z {
            add(&mut map, ANGLE_Z_PARAM, -30.0, 30.0, 0.0);
        }
        add(&mut map, "ParamPlain", -10.0, 10.0, 0.0);
        Arc::new(map)
    }

    #[test]
    fn director_fades_from_previous_pose_and_returns_to_moving_idle() {
        let mut stack = PoseStack::from_pose_map(synthetic_map(true, true));
        stack.update(0.016).unwrap();
        let from = stack.get_parameter(ANGLE_Z_PARAM).unwrap();
        assert!(stack.set_director_parameter(ANGLE_Z_PARAM, DirectorBlend::Offset(30.0), 20.0));
        stack.update(0.016).unwrap();
        let first = stack.get_parameter(ANGLE_Z_PARAM).unwrap();
        assert!((first - from).abs() < 8.0);
        for _ in 0..24 { stack.update(0.016).unwrap(); }
        let peak = stack.get_parameter(ANGLE_Z_PARAM).unwrap();
        assert!(peak > 18.0);
        assert!(stack.clear_director_parameter(ANGLE_Z_PARAM));
        stack.update(0.016).unwrap();
        assert!((peak - stack.get_parameter(ANGLE_Z_PARAM).unwrap()).abs() < 8.0);
        for _ in 0..60 { stack.update(0.016).unwrap(); }
        assert!(stack.director.is_empty());
        assert!(stack.get_parameter(ANGLE_Z_PARAM).unwrap().abs() <= 3.0);
    }

    #[test]
    fn director_routes_fully_physics_owned_head_to_its_input() {
        let mut map = (*synthetic_map(false, true)).clone();
        map.add(Descriptor { key: pose::Key::param("AngleZ"), uid: 100, name: None, min: -30.0, max: 30.0, default: 0.0 });
        let json = SYNTHETIC_PHYSICS_JSON
            .replace("\"ParamAngleZ\"", "\"AngleZ\"")
            .replace("\"ParamHairFront\"", "\"ParamAngleZ\"")
            .replace("\"Weight\": 1", "\"Weight\": 100");
        let mut stack = PoseStack::from_pose_map(Arc::new(map));
        stack.attach_physics_json(json.as_bytes()).unwrap();
        assert_eq!(stack.director_inputs.get(ANGLE_Z_PARAM).map(String::as_str), Some("AngleZ"));
        assert!(stack.set_director_parameter(ANGLE_Z_PARAM, DirectorBlend::Offset(30.0), 20.0));
        for _ in 0..45 { stack.update(0.016).unwrap(); }
        assert!(stack.get_parameter("AngleZ").unwrap() > 18.0);
        assert!(stack.get_parameter(ANGLE_Z_PARAM).unwrap().abs() > 0.01);
        assert!(!stack.has_override_value(ANGLE_Z_PARAM));
    }

    #[test]
    fn blink_and_lips_keep_their_own_control() {
        let mut map = pose::PoseMap::new();
        for (uid, name) in [(1,"ParamEyeLOpen"), (2,"ParamMouthOpenY")] {
            map.add(Descriptor { key: pose::Key::from_param(name.into()), uid, name: None, min: 0.0, max: 1.2, default: 1.0 });
        }
        let mut stack = PoseStack::from_pose_map(Arc::new(map));
        stack.enable_blink(&["ParamEyeLOpen".into()]);
        stack.set_lip_parameter("ParamMouthOpenY", 0.42);
        assert!(!stack.set_director_parameter("ParamMouthOpenY", DirectorBlend::Expression, -1.0));
        assert!(stack.set_director_parameter("ParamEyeLOpen", DirectorBlend::EyeRatio, -0.4));
        for _ in 0..100 { stack.update(0.016).unwrap(); }
        assert!((stack.get_parameter("ParamEyeLOpen").unwrap() - 0.60).abs() < 0.01);
        stack.elapsed = 3.975;
        stack.update(0.016).unwrap();
        assert!(stack.get_parameter("ParamEyeLOpen").unwrap() < 0.01);
        assert_eq!(stack.get_parameter("ParamMouthOpenY"), Some(0.42));
    }

    #[test]
    fn dt_must_be_finite_and_positive_and_rejection_keeps_state() {
        let mut stack = PoseStack::from_pose_map(synthetic_map(false, false));
        for bad in [0.0_f32, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let err = stack.update(bad).expect_err("非法 dt 必须被拒");
            // NaN != NaN，用位模式比较。
            assert_eq!(err.0.to_bits(), bad.to_bits());
            assert!(err.to_string().contains("非法 dt"));
        }
        assert_eq!(stack.elapsed(), 0.0, "拒绝时不得推进时钟");
        assert!(stack.update(FIXED_DT_60HZ).is_ok());
        assert!(stack.elapsed() > 0.0);
    }

    #[test]
    fn missing_parameter_is_reported_not_written() {
        let mut stack = PoseStack::from_pose_map(synthetic_map(false, false));
        assert!(!stack.set_parameter("ParamNope", 1.0));
        assert!(!stack.has_input_value("ParamNope"));
        assert_eq!(stack.get_parameter("ParamNope"), None);
        assert!(stack.set_parameter("ParamPlain", 2.5));
        assert!(stack.has_input_value("ParamPlain"));
    }

    #[test]
    fn base_defaults_then_input_overrides() {
        let mut stack = PoseStack::from_pose_map(synthetic_map(false, false));
        stack.update(FIXED_DT_60HZ).unwrap();
        // base：未设置 → 默认值 0。
        assert_eq!(stack.get_parameter("ParamPlain"), Some(0.0));
        // input 层覆盖 base。
        stack.set_parameter("ParamPlain", 7.0);
        assert_eq!(stack.get_parameter("ParamPlain"), Some(7.0));
    }

    #[test]
    fn idle_drives_breath_and_is_not_stuck_after_clear() {
        // 回归：旧实现里 idle 被并入持久累积态后，一旦设置过同键用户值，
        // clear 也无法让 idle 恢复。新实现每帧重算 idle 层。
        let mut stack = PoseStack::from_pose_map(synthetic_map(true, true));

        // t=0 时呼吸正弦取最小值 0。
        stack.update(FIXED_DT_60HZ).unwrap();
        let t0 = stack.get_parameter(BREATH_PARAM).unwrap();
        assert!((0.0..=1.0).contains(&t0), "呼吸值应在 [min,max] 内：{t0}");

        // 用户覆盖呼吸 → 生效（input > idle）。
        stack.set_parameter(BREATH_PARAM, 0.75);
        assert_eq!(stack.get_parameter(BREATH_PARAM), Some(0.75));

        // 撤销后下一帧恢复 idle 驱动值（不再是卡死的 0.75）。
        assert!(stack.clear_parameter(BREATH_PARAM));
        assert!(!stack.has_input_value(BREATH_PARAM));
        stack.update(FIXED_DT_60HZ).unwrap();
        let resumed = stack.get_parameter(BREATH_PARAM).unwrap();
        assert!((0.0..=1.0).contains(&resumed));
    }

    #[test]
    fn override_layer_beats_everything_and_clear_restores() {
        let mut stack = PoseStack::from_pose_map(synthetic_map(true, false));
        stack.update(FIXED_DT_60HZ).unwrap();

        stack.set_parameter("ParamPlain", 3.0);
        assert!(stack.override_parameter("ParamPlain", -9.0));
        assert_eq!(stack.get_parameter("ParamPlain"), Some(-9.0));

        // 同键三层并存：override > input > idle/base。
        assert!(stack.has_override_value("ParamPlain"));
        assert!(stack.has_input_value("ParamPlain"));

        // 撤销 override → 回落到 input 层的 3.0。
        assert!(stack.clear_override_parameter("ParamPlain"));
        assert_eq!(stack.get_parameter("ParamPlain"), Some(3.0));
    }

    /// **P0-2 回归（同帧先后写）**：动作预设写 `final_override`，待机微表情写
    /// input —— 即使 idle 在同一帧**更晚**写，也不能盖掉表情的嘴/眉。
    ///
    /// 复刻 `l2d-wasm-demo/src/web/surface/input.rs` 的真实顺序：
    /// 先 `override_parameter`（预设）…… 后 `set_parameter`（`apply_idle_life`）。
    /// 旧实现把预设也写 input 层，于是后写的 idle 会赢（表情闪一下又变平）。
    #[test]
    fn idle_micro_expression_written_after_preset_cannot_override_it() {
        let mut map = pose::PoseMap::new();
        for (i, id) in ["ParamMouthForm", "ParamBrowLY", "ParamBrowRY"]
            .into_iter()
            .enumerate()
        {
            map.add(Descriptor {
                key: pose::Key::from_param(id.to_owned()),
                uid: i as u64 + 1,
                name: None,
                min: -10.0,
                max: 10.0,
                default: 0.0,
            });
        }
        let mut stack = PoseStack::from_pose_map(Arc::new(map));
        stack.update(FIXED_DT_60HZ).unwrap();

        // 同帧顺序：预设（final_override）在前，idle 微表情（input）在后。
        stack.override_parameter("ParamMouthForm", 1.0);
        stack.override_parameter("ParamBrowLY", 0.6);
        stack.set_parameter("ParamMouthForm", 0.5);
        stack.set_parameter("ParamBrowLY", -0.05);

        assert_eq!(
            stack.get_parameter("ParamMouthForm"),
            Some(1.0),
            "idle 后写不得盖掉表情嘴形"
        );
        assert_eq!(
            stack.get_parameter("ParamBrowLY"),
            Some(0.6),
            "idle 后写不得盖掉表情眉"
        );

        // 到点整批撤销 → 回到 idle/input 层的值（预设不再持有 override）。
        assert!(stack.clear_override_parameter("ParamMouthForm"));
        assert!(stack.clear_override_parameter("ParamBrowLY"));
        assert_eq!(stack.get_parameter("ParamMouthForm"), Some(0.5));
        assert_eq!(stack.get_parameter("ParamBrowLY"), Some(-0.05));
        assert!(!stack.has_override_value("ParamMouthForm"));
    }

    #[test]
    fn idle_recomputes_each_frame_so_values_advance() {
        let mut stack = PoseStack::from_pose_map(synthetic_map(true, true));
        stack.update(FIXED_DT_60HZ).unwrap();
        let a = stack.get_parameter(ANGLE_Z_PARAM).unwrap();
        stack.update(FIXED_DT_60HZ).unwrap();
        stack.update(FIXED_DT_60HZ).unwrap();
        let b = stack.get_parameter(ANGLE_Z_PARAM).unwrap();
        // 正弦摆头随时间推进（t≈0 与 t≈3dt 的 sin 值不同）。
        assert!(a != b, "idle 应逐帧重算而非冻结：{a} vs {b}");
        assert!(a.abs() <= 15.0 && b.abs() <= 15.0);
    }

    /// 最小物理描述：ParamAngleZ（Angle 输入）→ 单摆锤（顶点 0 为根，
    /// 顶点 1 为摆锤）→ ParamHairFront（输出，指向顶点 1）。
    const SYNTHETIC_PHYSICS_JSON: &str = r#"{
        "Version": 3,
        "Meta": {
            "PhysicsSettingCount": 1,
            "TotalInputCount": 1,
            "TotalOutputCount": 1,
            "VertexCount": 1,
            "Fps": 60,
            "EffectiveForces": {"Gravity": {"X": 0, "Y": -1}, "Wind": {"X": 0, "Y": 0}},
            "PhysicsDictionary": []
        },
        "PhysicsSettings": [{
            "Id": "PhysicsSetting1",
            "Input": [{"Source": {"Target": "Parameter", "Id": "ParamAngleZ"},
                        "Weight": 1, "Type": "Angle", "Reflect": false}],
            "Output": [{"Destination": {"Target": "Parameter", "Id": "ParamHairFront"},
                         "VertexIndex": 1, "Scale": 1, "Weight": 1, "Reflect": false}],
            "Vertices": [{"Mobility": 0, "Delay": 0, "Acceleration": 0, "Radius": 10},
                          {"Mobility": 1, "Delay": 0.5, "Acceleration": 1, "Radius": 10}],
            "Normalization": {
                "Position": {"Minimum": -10, "Default": 0, "Maximum": 10},
                "Angle": {"Minimum": -10, "Default": 0, "Maximum": 10}
            }
        }]
    }"#;

    #[test]
    fn physics_layer_beats_input_but_final_override_beats_physics() {
        // 参数表：摆头（物理输入）+ 头发前摆（物理输出）。
        let mut map = pose::PoseMap::new();
        for (i, (id, min, max)) in [
            (ANGLE_Z_PARAM, -30.0_f32, 30.0_f32),
            ("ParamHairFront", -10.0, 10.0),
        ]
        .into_iter()
        .enumerate()
        {
            map.add(Descriptor {
                key: pose::Key::from_param(id.to_owned()),
                uid: i as u64 + 1,
                name: None,
                min,
                max,
                default: 0.0,
            });
        }
        let mut stack = PoseStack::from_pose_map(Arc::new(map));
        assert!(!stack.has_physics());
        stack
            .attach_physics_json(SYNTHETIC_PHYSICS_JSON.as_bytes())
            .expect("合成 physics3.json 应可解析");
        assert!(stack.has_physics());

        // input 层写死头发参数，同时给物理一个非零输入并步进数帧。
        stack.set_parameter("ParamHairFront", 5.0);
        stack.set_parameter(ANGLE_Z_PARAM, 30.0);
        for _ in 0..12 {
            stack.update(FIXED_DT_60HZ).unwrap();
        }
        let driven = stack.get_parameter("ParamHairFront").unwrap();
        assert!(
            (driven - 5.0).abs() > 1e-3,
            "physics 层（优先级 3）应覆盖 input 层（优先级 2）：{driven}"
        );

        // final_override（优先级 4）仍压过物理输出。
        stack.override_parameter("ParamHairFront", -4.0);
        assert_eq!(stack.get_parameter("ParamHairFront"), Some(-4.0));
        assert!(stack.clear_override_parameter("ParamHairFront"));
    }

    /// **待机开关（回归）**：关掉 idle 后连续 `update`，呼吸与 `ParamAngleZ`
    /// 都回到 base 默认值（不再写呼吸正弦、不再摆 ±3°）。
    #[test]
    fn idle_disabled_freezes_breath_and_angle_z_at_default() {
        let mut stack = PoseStack::from_pose_map(synthetic_map(true, true));
        assert!(stack.idle_enabled(), "缺省应为开");
        stack.set_idle_enabled(false);
        assert!(!stack.idle_enabled());
        for _ in 0..30 {
            stack.update(FIXED_DT_60HZ).unwrap();
            assert_eq!(
                stack.get_parameter(ANGLE_Z_PARAM),
                Some(0.0),
                "关待机后 ParamAngleZ 必须保持默认"
            );
            assert_eq!(
                stack.get_parameter(BREATH_PARAM),
                Some(0.0),
                "关待机后 ParamBreath 必须保持默认"
            );
        }
    }

    /// **待机开关（回归）**：开着时会离开默认——否则上一条断言可能是在测一个
    /// 从来不动的参数（假绿灯）。
    #[test]
    fn idle_enabled_moves_angle_z_off_default() {
        let mut stack = PoseStack::from_pose_map(synthetic_map(true, true));
        let mut left_default = false;
        for _ in 0..60 {
            stack.update(FIXED_DT_60HZ).unwrap();
            if stack.get_parameter(ANGLE_Z_PARAM) != Some(0.0) {
                left_default = true;
                break;
            }
        }
        assert!(left_default, "开待机时 ParamAngleZ 应离开默认");
    }

    /// **物理跟导演（回归）**：`final_override` 上的 `ParamAngleZ` 进物理输入，
    /// 且同一参数上 `final_override` 赢过 idle 的 ±3°。
    ///
    /// 合成物理：`ParamAngleZ`（Angle 输入）→ 单摆锤 → `ParamHairFront`（输出）。
    #[test]
    fn final_override_angle_z_reaches_physics_and_outranks_idle() {
        fn phys_stack() -> PoseStack {
            let mut map = pose::PoseMap::new();
            for (i, (id, min, max)) in [
                (ANGLE_Z_PARAM, -30.0_f32, 30.0_f32),
                ("ParamHairFront", -10.0, 10.0),
            ]
            .into_iter()
            .enumerate()
            {
                map.add(Descriptor {
                    key: pose::Key::from_param(id.to_owned()),
                    uid: i as u64 + 1,
                    name: None,
                    min,
                    max,
                    default: 0.0,
                });
            }
            let mut stack = PoseStack::from_pose_map(Arc::new(map));
            stack
                .attach_physics_json(SYNTHETIC_PHYSICS_JSON.as_bytes())
                .expect("合成 physics3.json 应可解析");
            stack
        }

        // 对照：关待机、无 override → 物理输入恒为默认 0，头发不被动。
        let mut cold = phys_stack();
        cold.set_idle_enabled(false);
        for _ in 0..120 {
            cold.update(FIXED_DT_60HZ).unwrap();
        }
        assert_eq!(
            cold.get_parameter("ParamHairFront"),
            Some(0.0),
            "无输入时物理不该动（证明下一步的位移来自 final_override）"
        );

        // 关待机 + override `ParamAngleZ=30`：物理输入只能来自 final_override，
        // 头发被带着走（若 final_override 不进物理，输入恒为默认 0，头发不会动）。
        let mut off = phys_stack();
        off.set_idle_enabled(false);
        off.override_parameter(ANGLE_Z_PARAM, 30.0);
        for _ in 0..120 {
            off.update(FIXED_DT_60HZ).unwrap();
        }
        let driven = off.get_parameter("ParamHairFront").unwrap();
        assert!(
            (driven - 0.0).abs() > 1e-3,
            "final_override 上的 ParamAngleZ 必须进物理输入：{driven}"
        );

        // 开待机 + 同样的 override：override 赢过 ±3°，物理输出应与关待机逐帧一致。
        //
        // **判据必须避开物理角度归一化的钳位干扰**：归一化上限是 10，若两侧都用
        // 30，30±3 都会被钳成同一个值，即使 idle 顶掉 override 也看不出差别
        // （原实现的漏洞）。这里改用**落在 [-10,10] 内**的 5.0：idle 的 ±3 也在
        // 量程内、不会被钳。若 idle 赢，开待机的物理输入会是时变的 ±3 正弦，输出
        // 与关待机的常量 5.0 **不可能逐位相等**；只有 override 真赢（两侧输入都是
        // 常量 5.0）才相等。
        let mut off_small = phys_stack();
        off_small.set_idle_enabled(false);
        off_small.override_parameter(ANGLE_Z_PARAM, 5.0);
        for _ in 0..120 {
            off_small.update(FIXED_DT_60HZ).unwrap();
        }
        let mut on = phys_stack();
        on.override_parameter(ANGLE_Z_PARAM, 5.0);
        for _ in 0..120 {
            on.update(FIXED_DT_60HZ).unwrap();
        }
        assert_eq!(
            on.get_parameter("ParamHairFront").unwrap(),
            off_small.get_parameter("ParamHairFront").unwrap(),
            "final_override（5.0，未触钳位）应赢过 idle 的 ±3°：两条轨迹必须逐位相等"
        );
    }

    /// **待机摆头让开（回归 1，2026-10-14）**：目标 → 1 之后连续几帧
    /// `ParamAngleZ` 保持默认，而**呼吸仍离开默认**——证明让开的只是摆头，
    /// 不是把整个 idle 层停掉（那是 `idle_enabled = false` 的语义）。
    #[test]
    fn suppressed_idle_sway_holds_default_while_breath_keeps_running() {
        let mut stack = PoseStack::from_pose_map(synthetic_map(true, true));
        // 先跑几帧让摆头真的动起来（否则「保持默认」可能是假绿灯）。
        for _ in 0..8 {
            stack.update(FIXED_DT_60HZ).unwrap();
        }
        assert_ne!(
            stack.get_parameter(ANGLE_Z_PARAM),
            Some(0.0),
            "让开之前摆头应当在动"
        );

        stack.set_idle_sway_suppressed(true);
        stack.update(FIXED_DT_60HZ).unwrap();
        let step = FIXED_DT_60HZ / SWAY_SUPPRESS_ATTACK_S;
        assert!(
            (stack.idle_sway_suppress() - step).abs() < 1e-6,
            "0→1 应按 200ms 追满（单帧步长 {step}，实得 {}）",
            stack.idle_sway_suppress()
        );
        for _ in 0..12 {
            stack.update(FIXED_DT_60HZ).unwrap();
        }
        assert_eq!(stack.idle_sway_suppress(), 1.0, "让开应在 200ms 内追到 1");

        for _ in 0..10 {
            stack.update(FIXED_DT_60HZ).unwrap();
            assert_eq!(
                stack.get_parameter(ANGLE_Z_PARAM),
                Some(0.0),
                "让开期间 ParamAngleZ 必须保持默认"
            );
            assert_ne!(
                stack.get_parameter(BREATH_PARAM),
                Some(0.0),
                "让开只让摆头，呼吸仍须离开默认"
            );
        }
    }

    /// 合成大写 snake 参数表：`PARAM_BREATH` / `PARAM_ANGLE_Z` / `PARAM_ANGLE_X`。
    fn uppercase_map() -> Arc<pose::PoseMap> {
        let mut map = pose::PoseMap::new();
        for (i, (id, min, max)) in [
            ("PARAM_BREATH", 0.0_f32, 1.0_f32),
            ("PARAM_ANGLE_Z", -30.0, 30.0),
            ("PARAM_ANGLE_X", -30.0, 30.0),
        ]
        .into_iter()
        .enumerate()
        {
            map.add(Descriptor {
                key: pose::Key::from_param(id.to_owned()),
                uid: i as u64 + 1,
                name: None,
                min,
                max,
                default: 0.0,
            });
        }
        Arc::new(map)
    }

    /// **0.5.0 rc.1 binder 接线（回归）**：idle 层的呼吸 / 摆头必须按 [`ParamBinder`]
    /// 改写到模型实际 id（大写 snake），而不是表里不存在的标准名。
    ///
    /// 注：标准语义名 → 实际 id 的解析收在 `ModelRendererCore` 的写参数入口
    /// （[crate::renderer::ModelRendererCore::set_parameter] 等），本栈只暴露精确
    /// 写入；这里验证的是**栈内部驱动**（idle 层）的改绑。
    #[test]
    fn binder_redirects_idle_params_to_model_ids() {
        // 对照组：不绑定时 idle 写标准名，大写 snake 表里没有 → 呼吸/摆头静默空转。
        let mut unbound = PoseStack::from_pose_map(uppercase_map());
        for _ in 0..30 {
            unbound.update(FIXED_DT_60HZ).unwrap();
        }
        assert_eq!(unbound.get_parameter("PARAM_BREATH"), Some(0.0));
        assert_eq!(unbound.get_parameter("PARAM_ANGLE_Z"), Some(0.0));

        // 绑定后：同一条正弦落到实际 id。
        let binder = ParamBinder::from_ids(["PARAM_BREATH", "PARAM_ANGLE_Z", "PARAM_ANGLE_X"]);
        let mut bound = PoseStack::from_pose_map(uppercase_map());
        bound.bind_idle_params(&binder);
        for _ in 0..30 {
            bound.update(FIXED_DT_60HZ).unwrap();
        }
        assert!(
            bound.get_parameter("PARAM_BREATH") != Some(0.0),
            "呼吸应写到 PARAM_BREATH 而非不存在的 ParamBreath"
        );
        assert!(
            bound.get_parameter("PARAM_ANGLE_Z") != Some(0.0),
            "摆头应写到 PARAM_ANGLE_Z 而非不存在的 ParamAngleZ"
        );
        // 精确写入仍按字面 id（写参数入口的解析在 core，栈不重复做）。
        assert!(bound.set_parameter("PARAM_ANGLE_X", 5.0));
        assert_eq!(bound.get_parameter("PARAM_ANGLE_X"), Some(5.0));
    }

    /// **待机摆头缓回（回归 2，2026-10-14）**：目标回到 0 后，摆头在 350ms 内离开
    /// 默认，且恢复后的正弦与「从未抑制、同一 `elapsed`」的对照**逐位同相**
    /// （抑制只压幅值，不重置相位）。
    #[test]
    fn idle_sway_returns_within_release_time_and_keeps_its_phase() {
        let mut suppressed = PoseStack::from_pose_map(synthetic_map(true, true));
        let mut reference = PoseStack::from_pose_map(synthetic_map(true, true));

        let attack_frames = 14; // > 200ms，抑制稳到 1
        suppressed.set_idle_sway_suppressed(true);
        for _ in 0..attack_frames {
            suppressed.update(FIXED_DT_60HZ).unwrap();
            reference.update(FIXED_DT_60HZ).unwrap();
        }
        assert_eq!(suppressed.idle_sway_suppress(), 1.0);
        assert_eq!(suppressed.get_parameter(ANGLE_Z_PARAM), Some(0.0));
        // 对照仍在摆头——证明上一条不是「这条参数本来就不动」的假绿灯。
        assert_ne!(reference.get_parameter(ANGLE_Z_PARAM), Some(0.0));

        // 松手：目标回 0，按 350ms 追回；第一帧的步长 = dt / 350ms。
        suppressed.set_idle_sway_suppressed(false);
        suppressed.update(FIXED_DT_60HZ).unwrap();
        reference.update(FIXED_DT_60HZ).unwrap();
        let step = FIXED_DT_60HZ / SWAY_SUPPRESS_RELEASE_S;
        assert!(
            (suppressed.idle_sway_suppress() - (1.0 - step)).abs() < 1e-6,
            "1→0 应按 350ms 追回（实得 {}）",
            suppressed.idle_sway_suppress()
        );
        assert_ne!(
            suppressed.get_parameter(ANGLE_Z_PARAM),
            Some(0.0),
            "松手第一帧摆头就该离开默认（在 350ms 之内）"
        );

        // 多跑几帧越过 350ms，确保收敛到**恰好** 0（躲开 f32 残差）。
        for _ in 0..30 {
            suppressed.update(FIXED_DT_60HZ).unwrap();
            reference.update(FIXED_DT_60HZ).unwrap();
        }
        assert_eq!(suppressed.idle_sway_suppress(), 0.0, "缓回应收敛到 0");
        let got = suppressed.get_parameter(ANGLE_Z_PARAM);
        assert_ne!(got, Some(0.0), "缓回后摆头应重新离开默认");
        assert_eq!(
            got,
            reference.get_parameter(ANGLE_Z_PARAM),
            "恢复后必须与「从未抑制、同一 elapsed」的正弦同相"
        );
    }

    // ---- 0.5.0 rc.4：pose3 part 层 ----

    /// 合成 part 描述表（min 0 / max 1 / default 1，与 moc3 part 语义一致）。
    fn parts_map(ids: &[&str]) -> Arc<pose::PoseMap> {
        let mut map = pose::PoseMap::new();
        for (index, id) in ids.iter().enumerate() {
            map.add(Descriptor {
                key: pose::Key::from_part((*id).to_owned()),
                uid: 100 + index as u64,
                name: None,
                min: 0.0,
                max: 1.0,
                default: 1.0,
            });
        }
        Arc::new(map)
    }

    const SYNTHETIC_POSE3: &str = r#"{"Groups":[
        [{"Id":"ArmR_A","Link":[]},{"Id":"ArmR_B","Link":[]}],
        [{"Id":"ArmL_A","Link":[1]},{"Id":"ArmL_B","Link":[]}]
    ]}"#;

    #[test]
    fn pose3_layer_selects_one_part_per_group_and_links() {
        let mut stack = PoseStack::from_pose_map(parts_map(&[
            "ArmR_A", "ArmR_B", "ArmL_A", "ArmL_B", "Other",
        ]));
        assert!(!stack.has_pose_layer(), "未挂 pose3 时无 part 层");
        stack
            .attach_pose_json(SYNTHETIC_POSE3.as_bytes())
            .expect("合成 pose3 应可解析");
        assert!(stack.has_pose_layer());
        assert_eq!(stack.pose_part_counts(), (2, 3, 1));
        assert_eq!(stack.get_part_opacity("ArmR_A"), Some(1.0));
        assert_eq!(stack.get_part_opacity("ArmR_B"), Some(0.0));
        assert_eq!(stack.get_part_opacity("ArmL_A"), Some(1.0));
        assert_eq!(stack.get_part_opacity("ArmL_B"), Some(1.0));
        // 组外 part 保持默认可见；不存在的 part → None。
        assert_eq!(stack.get_part_opacity("Other"), Some(1.0));
        assert_eq!(stack.get_part_opacity("Missing"), None);
        for _ in 0..5 {
            stack.update(FIXED_DT_60HZ).unwrap();
        }
        assert_eq!(stack.get_part_opacity("ArmR_B"), Some(0.0));
    }

    #[test]
    fn pose3_layer_missing_keeps_all_parts_visible() {
        let stack = PoseStack::from_pose_map(parts_map(&["A", "B"]));
        assert!(!stack.has_pose_layer());
        assert_eq!(stack.get_part_opacity("A"), Some(1.0));
        assert_eq!(stack.get_part_opacity("B"), Some(1.0));
        assert_eq!(stack.pose_part_counts(), (0, 0, 0));
    }

    #[test]
    fn invalid_pose3_json_is_rejected_and_keeps_old_layer() {
        let mut stack = PoseStack::from_pose_map(parts_map(&["ArmR_A", "ArmR_B"]));
        let err = stack
            .attach_pose_json(b"{oops")
            .expect_err("坏 pose3 必须被拒");
        assert!(matches!(err, PoseStackError::PoseJson(_)));
        assert!(!stack.has_pose_layer(), "失败不得留下半个层");
        stack
            .attach_pose_json(SYNTHETIC_POSE3.as_bytes())
            .expect("好 pose3 应可解析");
        assert!(stack.has_pose_layer());
        // 再来一次坏的：旧层必须保留（状态不变）。
        assert!(stack.attach_pose_json(br#"{"Groups":{}}"#).is_err());
        assert!(stack.has_pose_layer());
        assert_eq!(stack.get_part_opacity("ArmR_B"), Some(0.0));
    }
}
