//! 将作者资源混入当帧姿态，物理继续读取合成后的参数。

use std::sync::Arc;

use ayagami::pose::{Key, Pose};

use crate::asset::authored::{Expression, Motion, Target, fade, lerp};

#[derive(Debug, Clone)]
pub enum Clip {
    Motion(Arc<Motion>),
    Expression(Arc<Expression>),
}

#[derive(Debug, Clone)]
pub struct ClipFrame {
    pub serial: u64,
    pub clip: Clip,
    pub elapsed: f32,
    pub remaining: f32,
    pub strength: f32,
}

struct Layer {
    frame: ClipFrame,
    release: Option<(f32, f32)>,
}

#[derive(Default)]
pub(super) struct AuthoredPose {
    layers: Vec<Layer>,
    eyes: Vec<String>,
    mouths: Vec<String>,
}

impl AuthoredPose {
    pub(super) fn bind(&mut self, eyes: &[String], mouths: &[String]) {
        *self = Self {
            eyes: eyes.to_vec(),
            mouths: mouths.to_vec(),
            ..Self::default()
        };
    }

    pub(super) fn set_frames(&mut self, frames: Vec<ClipFrame>) {
        for layer in &mut self.layers {
            if layer.release.is_none()
                && frames
                    .iter()
                    .all(|frame| frame.serial != layer.frame.serial)
            {
                let fade_out = match &layer.frame.clip {
                    Clip::Motion(clip) => clip.fade_out_time,
                    Clip::Expression(clip) => clip.fade_out_time,
                };
                // 打断时从当前权重衰减，避免零淡出资源突然清空。
                layer.release = Some((0.0, fade_out.clamp(0.08, 0.25)));
            }
        }
        for frame in frames {
            if let Some(layer) = self
                .layers
                .iter_mut()
                .find(|layer| layer.frame.serial == frame.serial && layer.release.is_none())
            {
                layer.frame = frame;
            } else {
                self.layers.push(Layer {
                    frame,
                    release: None,
                });
            }
        }
    }

    pub(super) fn advance(&mut self, dt: f32) {
        self.layers.retain_mut(|layer| match &mut layer.release {
            Some((elapsed, duration)) => {
                *elapsed += dt;
                *elapsed < *duration
            }
            None => true,
        });
    }

    pub(super) fn apply(&self, pose: &mut Pose) {
        // 动作先取代它写到的通用参数，表情随后以当帧合成值为底值。
        for layer in &self.layers {
            if let Clip::Motion(clip) = &layer.frame.clip {
                self.motion(pose, layer, clip);
            }
        }
        for layer in &self.layers {
            if let Clip::Expression(clip) = &layer.frame.clip {
                let weight = layer.weight()
                    * fade(layer.frame.elapsed, clip.fade_in_time)
                    * fade(layer.frame.remaining, clip.fade_out_time);
                if weight <= 0.0 {
                    continue;
                }
                for param in &clip.parameters {
                    if !crate::asset::lip_sync::writes_mouth(&self.mouths, &param.id) {
                        blend(pose, &Key::param(param.id.as_str()), |base| {
                            param.mix(base, weight)
                        });
                    }
                }
            }
        }
    }

    fn motion(&self, pose: &mut Pose, layer: &Layer, clip: &Motion) {
        let frame = &layer.frame;
        let time = clip.time(frame.elapsed);
        let eye_curve = clip
            .curves
            .iter()
            .find(|curve| curve.target == Target::Model && curve.id == "EyeBlink");
        let eye = eye_curve.map_or(1.0, |curve| curve.sample(time));
        for curve in &clip.curves {
            let weight = layer.weight() * clip.weight(curve, frame.elapsed, frame.remaining);
            if weight <= 0.0 {
                continue;
            }
            let value = curve.sample(time);
            match curve.target {
                Target::Parameter
                    if !crate::asset::lip_sync::writes_mouth(&self.mouths, &curve.id) =>
                {
                    let value = if self.eyes.contains(&curve.id) {
                        value * eye
                    } else {
                        value
                    };
                    blend(pose, &Key::param(curve.id.as_str()), |base| {
                        lerp(base, value, weight)
                    });
                }
                Target::PartOpacity => {
                    blend(pose, &Key::part(curve.id.as_str()), |base| {
                        lerp(base, value, weight)
                    });
                }
                // LipSync 是组级嘴型通道。在桌面表演里由语音统一写入。
                _ => {}
            }
        }
        if let Some(curve) = eye_curve {
            let weight = layer.weight() * clip.weight(curve, frame.elapsed, frame.remaining);
            for id in &self.eyes {
                if crate::asset::lip_sync::writes_mouth(&self.mouths, id)
                    || clip
                        .curves
                        .iter()
                        .any(|curve| curve.target == Target::Parameter && &curve.id == id)
                {
                    continue;
                }
                let key = Key::param(id.as_str());
                if let Some((_, desc)) = pose.map().get(&key) {
                    let value = lerp(desc.min, desc.default, eye);
                    blend(pose, &key, |base| lerp(base, value, weight));
                }
            }
        }
    }
}

impl Layer {
    fn weight(&self) -> f32 {
        self.frame.strength
            * self
                .release
                .map_or(1.0, |(elapsed, duration)| 1.0 - fade(elapsed, duration))
    }
}

fn blend(pose: &mut Pose, key: &Key, mix: impl FnOnce(f32) -> f32) {
    if let Some(base) = pose.get_flattened(key) {
        pose.set(key, mix(base));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pose_stack::{DirectorBlend, PoseStack};
    use ayagami::pose::{Descriptor, PoseMap};

    #[test]
    fn authored_pose_owns_only_its_targets_and_releases_to_the_current_base() {
        let mut map = PoseMap::new();
        for (index, id) in ["Custom", "SpeechMouth", "ParamEyeLOpen", "ParamBreath"]
            .into_iter()
            .enumerate()
        {
            map.add(Descriptor {
                key: Key::from_param(id.to_owned()),
                uid: index as u64 + 1,
                name: None,
                min: 0.0,
                max: 1.0,
                default: 0.1,
            });
        }
        let mut stack = PoseStack::from_pose_map(Arc::new(map));
        let eyes = [String::from("ParamEyeLOpen")];
        stack.bind_authored_groups(&eyes, &["SpeechMouth".into()]);
        stack.enable_blink(&eyes);
        stack.set_lip_parameter("SpeechMouth", 0.37);
        stack.set_director_parameter("Custom", DirectorBlend::Expression, 0.2);
        let expression = Arc::new(Expression::parse(br#"{"FadeInTime":0,"FadeOutTime":0.2,
            "Parameters":[{"Id":"Custom","Value":0.2,"Blend":"Add"},{"Id":"SpeechMouth","Value":1}]}"#).unwrap());
        let motion = Arc::new(
            Motion::parse(
                br#"{"Version":3,"Meta":{"Duration":3},
            "Curves":[{"Id":"Custom","Target":"Parameter","Segments":[0,0.5]},
            {"Id":"SpeechMouth","Target":"Parameter","Segments":[0,0.9]},
            {"Id":"LipSync","Target":"Model","Segments":[0,1]}]}"#,
                Some(0.0),
                Some(0.2),
            )
            .unwrap(),
        );
        let frame = |serial, clip| ClipFrame {
            serial,
            clip,
            elapsed: 0.5,
            remaining: 1.0,
            strength: 1.0,
        };
        stack.set_authored_frames(vec![
            frame(1, Clip::Motion(motion.clone())),
            frame(2, Clip::Expression(expression)),
        ]);
        for _ in 0..20 {
            stack.update(0.02).unwrap();
            assert!((stack.get_parameter("Custom").unwrap() - 0.7).abs() < 1e-6);
            assert_eq!(stack.get_parameter("SpeechMouth"), Some(0.37));
        }
        assert_eq!(stack.get_parameter("ParamEyeLOpen"), Some(0.1));
        assert!(stack.get_parameter("ParamBreath").unwrap() > 0.0);
        stack.set_authored_frames(vec![frame(3, Clip::Motion(motion))]);
        stack.update(0.02).unwrap();
        let replaced = stack.get_parameter("Custom").unwrap();
        assert!(replaced > 0.5 && replaced < 0.7);
        stack.set_authored_frames(vec![]);
        stack.update(0.02).unwrap();
        let interrupted = stack.get_parameter("Custom").unwrap();
        assert!(interrupted < replaced && interrupted > 0.4);
        stack.set_parameter("Custom", 0.3);
        stack.update(0.25).unwrap();
        assert!((stack.get_parameter("Custom").unwrap() - 0.48).abs() < 0.001);
        assert_eq!(stack.get_parameter("SpeechMouth"), Some(0.37));
    }
}
