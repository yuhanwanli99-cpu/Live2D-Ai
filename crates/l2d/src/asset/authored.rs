//! 模型清单中的作者表情和动作。
mod motion;

use std::{collections::BTreeMap, sync::Arc};

use serde::Deserialize;
use serde_json::Value;

use super::{LoadError, normalize_resource_ref};
pub use motion::{Motion, Target};

#[derive(Debug, Default)]
pub struct Catalog {
    pub expressions: Vec<ExpressionEntry>,
    /// 模型清单内的手工映射，随导入的模型保留。
    pub director: Value,
    pub motions: BTreeMap<String, Vec<Option<MotionEntry>>>,
}

#[derive(Debug)]
pub struct ExpressionEntry {
    pub name: String,
    pub file: String,
    pub clip: Option<Arc<Expression>>,
}

#[derive(Debug)]
pub struct MotionEntry {
    pub file: String,
    pub clip: Arc<Motion>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ExpressionRef {
    name: String,
    file: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MotionRef {
    file: String,
    fade_in_time: Option<f32>,
    fade_out_time: Option<f32>,
}

impl Catalog {
    pub(super) fn load(
        manifest: &Value,
        refs: &Value,
        base: &std::path::Path,
        mut read: impl FnMut(&str) -> Result<Vec<u8>, LoadError>,
    ) -> Self {
        let mut catalog = Self {
            director: manifest["DirectorPerformance"].clone(),
            ..Self::default()
        };
        for (index, value) in entries(&refs["Expressions"], base, "Expressions")
            .iter()
            .enumerate()
        {
            let Some(entry) =
                parse_ref::<ExpressionRef>(value, base, &format!("Expressions[{index}]"))
            else {
                if let Some(name) = value["Name"].as_str() {
                    catalog.expressions.push(ExpressionEntry {
                        name: name.to_owned(),
                        file: String::new(),
                        clip: None,
                    });
                }
                continue;
            };
            let clip = load_clip(base, &entry.file, &mut read, Expression::parse);
            // 保留损坏条目的名称，避免删掉其中一个重名条目后误选另一个。
            catalog.expressions.push(ExpressionEntry {
                name: entry.name,
                file: entry.file,
                clip,
            });
        }
        if let Some(groups) = refs["Motions"].as_object() {
            for (group, value) in groups {
                let list = entries(value, base, group)
                    .iter()
                    .enumerate()
                    .map(|(index, value)| {
                        let entry = parse_ref::<MotionRef>(
                            value,
                            base,
                            &format!("Motions.{group}[{index}]"),
                        )?;
                        let clip = load_clip(base, &entry.file, &mut read, |raw| {
                            Motion::parse(raw, entry.fade_in_time, entry.fade_out_time)
                        })?;
                        Some(MotionEntry {
                            file: entry.file,
                            clip,
                        })
                    })
                    .collect();
                catalog.motions.insert(group.clone(), list);
            }
        } else if !refs["Motions"].is_null() {
            log::warn!("{}: Motions 必须是对象", base.display());
        }
        catalog
    }
}

fn entries<'a>(value: &'a Value, base: &std::path::Path, name: &str) -> &'a [Value] {
    if let Some(list) = value.as_array() {
        return list;
    }
    if !value.is_null() {
        log::warn!("{}: {name} 必须是数组", base.display());
    }
    &[]
}

fn parse_ref<T: serde::de::DeserializeOwned>(
    value: &Value,
    base: &std::path::Path,
    location: &str,
) -> Option<T> {
    serde_json::from_value(value.clone())
        .map_err(|err| {
            log::warn!("{}: {location} ({value}): {err}", base.display());
        })
        .ok()
}

fn load_clip<T>(
    base: &std::path::Path,
    file: &str,
    read: &mut impl FnMut(&str) -> Result<Vec<u8>, LoadError>,
    parse: impl FnOnce(&[u8]) -> Result<T, String>,
) -> Option<Arc<T>> {
    let result = normalize_resource_ref(file)
        .and_then(|name| read(&name))
        .map_err(|err| err.to_string())
        .and_then(|raw| parse(&raw));
    match result {
        Ok(clip) => Some(Arc::new(clip)),
        Err(err) => {
            log::warn!("作者资源 {}: {err}", base.join(file).display());
            None
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Expression {
    #[serde(default = "expression_fade")]
    pub fade_in_time: f32,
    #[serde(default = "expression_fade")]
    pub fade_out_time: f32,
    pub parameters: Vec<ExpressionParameter>,
}

fn expression_fade() -> f32 {
    1.0
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ExpressionParameter {
    pub id: String,
    pub value: f32,
    #[serde(default)]
    pub blend: Blend,
}

#[derive(Debug, Default, Deserialize)]
pub enum Blend {
    #[default]
    Add,
    Multiply,
    Overwrite,
}

impl ExpressionParameter {
    pub fn mix(&self, base: f32, weight: f32) -> f32 {
        match self.blend {
            Blend::Add => base + self.value * weight,
            Blend::Multiply => base * lerp(1.0, self.value, weight),
            Blend::Overwrite => lerp(base, self.value, weight),
        }
    }
}

impl Expression {
    pub fn parse(raw: &[u8]) -> Result<Self, String> {
        let mut expression: Self = serde_json::from_slice(raw).map_err(|err| err.to_string())?;
        if expression.parameters.is_empty()
            || expression
                .parameters
                .iter()
                .any(|p| p.id.is_empty() || !p.value.is_finite())
        {
            return Err("表情缺少有效参数".into());
        }
        if expression.fade_in_time < 0.0 {
            expression.fade_in_time = expression_fade();
        }
        if expression.fade_out_time < 0.0 {
            expression.fade_out_time = expression_fade();
        }
        Ok(expression)
    }
}

pub(crate) fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a * (1.0 - t) + b * t
}

pub(crate) fn fade(time: f32, duration: f32) -> f32 {
    if duration <= 0.0 {
        return 1.0;
    }
    let t = (time / duration).clamp(0.0, 1.0);
    0.5 - 0.5 * (std::f32::consts::PI * t).cos()
}
