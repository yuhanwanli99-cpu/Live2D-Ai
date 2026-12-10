use serde::Deserialize;

use super::{fade, lerp};

#[derive(Debug)]
pub struct Motion {
    pub duration: f32,
    pub looping: bool,
    pub fade_in_time: f32,
    pub fade_out_time: f32,
    pub curves: Vec<Curve>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Target {
    Parameter,
    Model,
    PartOpacity,
}

#[derive(Debug)]
pub struct Curve {
    pub id: String,
    pub target: Target,
    pub fade_in_time: Option<f32>,
    pub fade_out_time: Option<f32>,
    first: Point,
    segments: Vec<Segment>,
}

#[derive(Debug, Clone, Copy)]
struct Point {
    time: f32,
    value: f32,
}

#[derive(Debug)]
enum Kind {
    Linear,
    Bezier(Point, Point),
    Step,
    InverseStep,
}

#[derive(Debug)]
struct Segment {
    kind: Kind,
    end: Point,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct File {
    version: u32,
    meta: Meta,
    curves: Vec<RawCurve>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Meta {
    duration: f32,
    #[serde(rename = "Loop", default)]
    looping: bool,
    fade_in_time: Option<f32>,
    fade_out_time: Option<f32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawCurve {
    id: String,
    target: Target,
    fade_in_time: Option<f32>,
    fade_out_time: Option<f32>,
    segments: Vec<f32>,
}

impl Motion {
    pub fn parse(raw: &[u8], fade_in: Option<f32>, fade_out: Option<f32>) -> Result<Self, String> {
        let File {
            version,
            meta,
            curves,
        } = serde_json::from_slice(raw).map_err(|err| err.to_string())?;
        if version != 3 || !meta.duration.is_finite() || meta.duration <= 0.0 || curves.is_empty() {
            return Err("动作版本、时长或曲线无效".into());
        }
        let curves = curves
            .into_iter()
            .map(Curve::parse)
            .collect::<Result<_, _>>()?;
        Ok(Self {
            duration: meta.duration,
            looping: meta.looping,
            fade_in_time: valid_fade(fade_in)
                .or(valid_fade(meta.fade_in_time))
                .unwrap_or(1.0),
            fade_out_time: valid_fade(fade_out)
                .or(valid_fade(meta.fade_out_time))
                .unwrap_or(1.0),
            curves,
        })
    }

    pub fn time(&self, elapsed: f32) -> f32 {
        if self.looping {
            elapsed.rem_euclid(self.duration)
        } else {
            elapsed.clamp(0.0, self.duration)
        }
    }

    pub fn weight(&self, curve: &Curve, elapsed: f32, remaining: f32) -> f32 {
        fade(elapsed, curve.fade_in_time.unwrap_or(self.fade_in_time))
            * fade(remaining, curve.fade_out_time.unwrap_or(self.fade_out_time))
    }
}

fn valid_fade(fade: Option<f32>) -> Option<f32> {
    fade.filter(|v| v.is_finite() && *v >= 0.0)
}

impl Curve {
    fn parse(raw: RawCurve) -> Result<Self, String> {
        let invalid = || format!("动作曲线 {} 的时间或段编码无效", raw.id);
        let mut encoded = raw.segments.into_iter();
        let first = read_point(&mut encoded).ok_or_else(&invalid)?;
        let mut previous = first;
        let mut segments = Vec::new();
        while let Some(tag) = encoded.next() {
            let kind = match tag {
                0.0 => Kind::Linear,
                1.0 => Kind::Bezier(
                    read_point(&mut encoded).ok_or_else(&invalid)?,
                    read_point(&mut encoded).ok_or_else(&invalid)?,
                ),
                2.0 => Kind::Step,
                3.0 => Kind::InverseStep,
                _ => return Err(invalid()),
            };
            let end = read_point(&mut encoded).ok_or_else(&invalid)?;
            if end.time <= previous.time
                || matches!(kind, Kind::Bezier(a, b) if
                a.time < previous.time || a.time > b.time || b.time > end.time)
            {
                return Err(invalid());
            }
            segments.push(Segment { kind, end });
            previous = end;
        }
        Ok(Self {
            id: raw.id,
            target: raw.target,
            fade_in_time: valid_fade(raw.fade_in_time),
            fade_out_time: valid_fade(raw.fade_out_time),
            first,
            segments,
        })
    }

    pub fn sample(&self, time: f32) -> f32 {
        if time < self.first.time {
            return self.first.value;
        }
        let index = self
            .segments
            .partition_point(|segment| segment.end.time <= time);
        let start = if index == 0 {
            self.first
        } else {
            self.segments[index - 1].end
        };
        let Some(segment) = self.segments.get(index) else {
            return start.value;
        };
        let end = segment.end;
        match segment.kind {
            Kind::Step => start.value,
            Kind::InverseStep => end.value,
            Kind::Linear => lerp(
                start.value,
                end.value,
                (time - start.time) / (end.time - start.time),
            ),
            Kind::Bezier(a, b) => {
                // 控制点的横坐标也是时间，先求出相应的曲线位置。
                let (mut lo, mut hi) = (0.0, 1.0);
                for _ in 0..24 {
                    let mid = (lo + hi) * 0.5;
                    if cubic(start.time, a.time, b.time, end.time, mid) < time {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                cubic(start.value, a.value, b.value, end.value, (lo + hi) * 0.5)
            }
        }
    }
}

fn read_point(encoded: &mut impl Iterator<Item = f32>) -> Option<Point> {
    let time = encoded.next()?;
    let value = encoded.next()?;
    (time.is_finite() && time >= 0.0 && value.is_finite()).then_some(Point { time, value })
}

fn cubic(a: f32, b: f32, c: f32, d: f32, t: f32) -> f32 {
    let (ab, bc, cd) = (lerp(a, b, t), lerp(b, c, t), lerp(c, d, t));
    lerp(lerp(ab, bc, t), lerp(bc, cd, t), t)
}
