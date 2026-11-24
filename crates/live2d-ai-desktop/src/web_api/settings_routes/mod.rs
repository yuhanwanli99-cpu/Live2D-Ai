//! 设置管理路由（`/api/v1/settings` + `/api/v1/settings/test/{llm,tts}`，D1 §1.2）。
//!
//! 责任：
//! - `GET /api/v1/settings`：返回脱敏 [`SettingsView`]（**不**含密钥——
//!   P0-1）。走
//!   [`live2d_ai_runtime::settings::view::settings_to_view_with_keys_and_model`]，
//!   `has_api_key` 由**调用方注入的 `lookup`** 决定（= 「值真的读得到」）；
//!   `active_model_id` 由 dispatch 层从真实 registry 透传（阶段5 D40）。
//!   本路由自己不读 env（不放行 `std::env::var`，见 AGENTS「密钥真源 = .env」）。
//! - `PATCH /api/v1/settings`：body 解析为 [`PatchBody`] → 内部归并为
//!   [`SettingsPatch`] → [`apply_patch`] → 若 [`PatchOutcome::Updated`] 再经
//!   [`plan_atomic_write`] 写盘 + rename。
//! - `POST /api/v1/settings/test/llm` / `test/tts`：用**暂存配置**做一次
//!   **连通性探针**（`GET {base_url}/models`，2026-10-18 起两者同一纪律：
//!   **不真跑一次对话 / 不合成**），**不**落盘——失败分类按 D1 错误码。
//!
//! 安全：
//! - P0-1：响应中**永不出密钥**——脱敏视图保证。
//!
//! # 密钥绑定：单一三态规则（2026-09 P5 起）
//!
//! `{"llm":{"api_key_env":null}}`（`tts` 段同款）**就是**清除绑定：字段级
//! `Option<Option<String>>` 的显式 `null` 直接落进
//! [`live2d_ai_runtime::settings::patch::LlmPatch::api_key_env`]，由
//! [`apply_patch`] 清空并触发写盘。
//!
//! 这里**没有** `clear_api_key` 标志，也**没有**「无 clear 标志的
//! `api_key_env: null` 视为保持原值」的改写层：曾经的双层包装（桌面层
//! `PatchLlmBody`/`PatchTtsBody` + `inject_clear_key_flag`）已删除——
//! 一个字段有两种「清除」语法时前端与服务端各发一套，语义漂移时没人知道
//! 该信哪个；前端 `Tri.clear()`（序列化为 `null`）本来就能可靠表达「清空」。
//! 注：body 里再出现 `clear_api_key` 现在是**未知键**，按 serde 缺省被忽略。
//!
//! D-P0C（2026-08-29）补充：PATCH 写盘成功（200）后调 caller 注入的
//! `patch_after_hook` 闭包，**让 dispatch 层**（拥有 supervisor 槽位）做
//! 「动态装配 / 触发 reload」决策，把 [`ApplyStatus`] 回填到响应 body
//! ——前端按状态显示正确文案，不再误报「已热重载」与「实际 503」错位。

use serde::Deserialize;
use tiny_http::{Response, StatusCode};

use live2d_ai_runtime::AppSettings;
use live2d_ai_runtime::settings::patch::{
    PatchOutcome, SettingsPatch, apply_patch, plan_atomic_write,
};
use live2d_ai_runtime::settings::view::settings_to_view_with_keys_and_model;

use crate::web_api::app_routes::json_response;
use crate::web_api::dto::{ApplyStatus, ErrorDetail, ErrorResponse};

/// `Option<Option<T>>` 的三态反序列化。
///
/// serde 默认把「字段缺省」与「显式 `null`」都塌缩成 `None`，HTTP 端就没法
/// 表达「不修改 vs 主动清空」。本模块把它们拆开：
/// - 字段缺省 → 由 `#[serde(default)]` 给出 `None`（**不调用**本函数）；
/// - 显式 `null` → `Option::<T>::deserialize` 得 `None` → 包一层 `Some(None)`；
/// - 显式值 → `Some(Some(v))`。
///
/// 语义与原先的 `serde_with::rust::double_option::deserialize` 逐字相同
/// （2026-10-05 W1-C / D4：本 crate 只用到 deserialize 面，故不再为该 crate
/// 挂直接依赖；runtime 的 `SettingsPatch` 仍走 serde_with，未动）。
mod double_option {
    use serde::Deserialize;

    pub(super) fn deserialize<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
    where
        D: serde::Deserializer<'de>,
        T: Deserialize<'de>,
    {
        Option::<T>::deserialize(deserializer).map(Some)
    }
}

/// `GET /api/v1/settings` 处理器。
///
/// `lookup` 由 dispatch 层注入（生产路径 = `live2d_ai_runtime::secrets::lookup`），
/// 让响应里的 `has_api_key` 与 DTO 状态口径一致：**声明了键名且值真的读得到**。
///
/// `active_model_id` 同样由 dispatch 层从**真实模型 registry** 读出并透传
/// （阶段5 D40）：前端靠它把 `action.models` 里本模型的覆盖与全局逐键合并。
pub fn handle_get(
    current: &AppSettings,
    lookup: &dyn Fn(&str) -> Option<String>,
    active_model_id: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let view = settings_to_view_with_keys_and_model(current, lookup, active_model_id);
    json_response(StatusCode(200), &view)
}

/// PATCH body：与 runtime [`SettingsPatch`] **逐段同形**（P5 收敛）。
///
/// 各段都是段级三态 `Option<Option<…>>`：
/// - 段缺省 → `None`（不参与）；
/// - 段是 `null` → `Some(None)`（整段清空，走 runtime 段级清空语义）；
/// - 段是对象 → `Some(Some(patch))`（字段级三态逐字段合并）。
///
/// 段内**直接**持有 runtime 的 `LlmPatch` / `TtsPatch` / …：字段级三态
/// （缺省 / `null` / 值）由 runtime 类型自己的 `double_option` serde 属性
/// 负责。P5 前那层 `PatchLlmBody` / `PatchTtsBody` 包装（`#[serde(flatten)]`
/// + 段级 `clear_api_key`）已删除——见模块头「单一三态规则」。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PatchBody {
    /// 见 [`SettingsPatch::llm`]。字段级 `api_key_env: null` = 清除绑定。
    #[serde(default, deserialize_with = "double_option::deserialize")]
    pub llm: Option<Option<live2d_ai_runtime::settings::patch::LlmPatch>>,
    /// 见 [`SettingsPatch::tts`]（同 `llm`）。
    #[serde(default, deserialize_with = "double_option::deserialize")]
    pub tts: Option<Option<live2d_ai_runtime::settings::patch::TtsPatch>>,
    /// 见 [`SettingsPatch::persona`]。
    #[serde(default, deserialize_with = "double_option::deserialize")]
    pub persona: Option<Option<live2d_ai_runtime::settings::patch::PersonaPatch>>,
    /// 见 [`SettingsPatch::action`]（2026-09-16，动作幅度倍率）。
    #[serde(default, deserialize_with = "double_option::deserialize")]
    pub action: Option<Option<live2d_ai_runtime::settings::patch::ActionPatch>>,
    /// W7 任务：顶层 dev_mode 三态补丁。语义同 SettingsPatch.dev_mode：
    /// - 缺省 = `None`（不修改）
    /// - `null` = `Some(None)`（显式关闭）
    /// - `true|false` = `Some(Some(b))`（显式设置）
    #[serde(default, deserialize_with = "double_option::deserialize")]
    pub dev_mode: Option<Option<bool>>,
}

impl PatchBody {
    /// 解析 JSON body 字符串为 [`PatchBody`]。
    pub fn parse(body: &str) -> Result<Self, String> {
        serde_json::from_str(body).map_err(|e| format!("JSON 解析失败: {e}"))
    }
}

/// PATCH 响应（写盘前/后端均用；指示是否落盘 + apply 状态）。
///
/// **D-P0C（2026-08-29）**：增加 `apply_status` 字段——dispatch 层在写盘
/// 成功后调用 `patch_after_hook` 拿到 [`ApplyStatus`]，回填到响应。前端
/// 按状态显示文案（**前端字符串锚点**：`"applied"` / `"restart_required"`
/// / `"queued"` / `"no_supervisor"`——前端按此分支显示文案；改动需同步）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct PatchResponse {
    /// 是否真的写了盘（[`PatchOutcome::NoChange`] → `false`）。
    pub persisted: bool,
    /// 写盘后的脱敏视图（与 GET 响应同构）。
    pub settings: live2d_ai_runtime::settings::view::SettingsView,
    /// 写盘后 supervisor 装载/重载状态（D-P0C）。
    ///
    /// 缺省 `NoSupervisor`（旧调用方/未传 hook 时回退）。`Applied` =
    /// 动态装配成功 / reload 已触发；`RestartRequired` = 保存成功但
    /// supervisor 无法动态创建（如 LLM/TTS 配置不全）。前端按此字段
    /// 选择 toast / saveStatus 文案——避免「已热重载」与「实际 503」错位。
    #[serde(default = "default_apply_status")]
    pub apply_status: ApplyStatus,
}

/// `apply_status` 字段的 serde default（D-P0C）。
///
/// 用于 `#[serde(default = ...)]`——`PatchResponse` 序列化时若调用方
/// 显式未填（`apply_status` 字段缺失），回退 `NoSupervisor`。本路径
/// **只**在外部直接构造 `PatchResponse` 而非经 `apply_and_write` 时
/// 触发（生产路径总会显式填值）；保留作 serde 完整字段契约。
#[allow(dead_code)]
fn default_apply_status() -> ApplyStatus {
    ApplyStatus::NoSupervisor
}

/// PATCH 写盘成功后的「动态装配/重载」钩子（D-P0C）。
///
/// 由 `dispatch` 层在调用 [`handle_patch`] 时传入；handler 在写盘成功
/// 后**同步**调用本钩子拿 [`ApplyStatus`]，回填到响应 body。`Fn() -> ApplyStatus`
/// 而非 `FnMut`：每次 PATCH 调用一次，闭包捕获 `&ServerContext` 即可。
/// 钩子**只在** `PatchOutcome::Updated` 路径触发；`NoChange` 不调用
/// （盘上无变化 = 不会有新装配）。
#[allow(dead_code)] // 命名类型：dispatch.rs 用闭包字面量（`Box<dyn Fn() -> _>`），type alias 留作文档锚点。
pub type PatchAfterHook = Box<dyn Fn() -> ApplyStatus>;

/// `PATCH /api/v1/settings` 处理器（不写盘版本，仅返回 next settings）。
///
/// **写盘由调用方**通过 [`apply_and_write`] 触发（本模块函数是纯逻辑层）；
/// 路由层在 JSON 反序列化 / 校验后调用 [`apply_and_write`] 即可。
///
/// 写盘安全（D-P0A 修复点 3）：
/// - 写盘前 `create_dir_all` 父目录（首次配置 `~/.config/live2d-ai/` 不存在
///   也能保存）；
/// - `rename(tmp, target)` 失败时**清理 tmp 文件**（不留垃圾）。
///
/// D-P0C：`after_hook` 在写盘成功（`persisted=true`）后被调用，dispatch
/// 层负责把返回的 `apply_status` 写进 `PatchResponse`。
pub fn apply_and_write(
    current: &AppSettings,
    patch: &SettingsPatch,
    config_path: &str,
    after_hook: Option<&dyn Fn() -> ApplyStatus>,
    lookup: &dyn Fn(&str) -> Option<String>,
    active_model_id: &str,
) -> Result<PatchResponse, ErrorResponse> {
    apply_and_write_with(
        current,
        patch,
        config_path,
        after_hook,
        lookup,
        active_model_id,
        None,
    )
}

/// [`apply_and_write`] 的可注入版本（测试用 `before_rename` 精确制造
/// 「读盘之后、rename 之前」的外部写入）。
///
/// M1R4R：写盘是「读盘 → 合并 → rename」。外部 B 可能落在读盘之后、rename
/// 之前——只按「最新磁盘」选一次基线仍会把它覆盖成旧基底+C。这里在 rename
/// 前**重新读盘做乐观校验**：与本次基线不一致就重读重放（最多 3 次），
/// 仍冲突则返回 `config_conflict`（409），B 原样保留。
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_and_write_with(
    current: &AppSettings,
    patch: &SettingsPatch,
    config_path: &str,
    after_hook: Option<&dyn Fn() -> ApplyStatus>,
    lookup: &dyn Fn(&str) -> Option<String>,
    active_model_id: &str,
    before_rename: Option<&dyn Fn()>,
) -> Result<PatchResponse, ErrorResponse> {
    let map_err = |msg: String| -> ErrorResponse {
        // apply_patch 返回的 String 形态错误码语义不细；按消息前缀判。
        if msg.contains("base_url 非法") {
            ErrorResponse::new(ErrorDetail::new("url_invalid", msg.clone()))
        } else if msg.contains("api_key_env 非法") {
            ErrorResponse::new(ErrorDetail::with_details(
                "invalid_env_name",
                msg.clone(),
                serde_json::json!({"section": if msg.starts_with("llm") {"llm"} else {"tts"}}),
            ))
        } else {
            ErrorResponse::new(ErrorDetail::new("invalid_payload", msg))
        }
    };

    let target = std::path::Path::new(config_path);
    for attempt in 0..3 {
        // 基线：读**原始文本**（既是合并基线，也是 rename 前的代次凭据）。
        // 只有明确 NotFound 才视为「首次保存、无冲突」；解析/IO 错误不得被
        // 当成无冲突继续覆盖（外部写了坏 TOML 时会把 B 静默换成旧基底+C）。
        let baseline_raw = match std::fs::read_to_string(target) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(ErrorResponse::new(ErrorDetail::new(
                    "persist_failed",
                    format!("读取现有配置失败：{e}"),
                )));
            }
        };
        let mut base = current.clone();
        if let Some(text) = baseline_raw.as_deref() {
            match AppSettings::from_toml_str(text) {
                Ok(on_disk) => {
                    if attempt > 0 || on_disk != *current {
                        base = on_disk;
                    }
                }
                Err(e) if attempt > 0 => {
                    // 重试时才发现基线坏：外部内容在插队，明确报冲突（不覆盖）。
                    tracing::warn!(path = config_path, error = %e, "重试时现有配置无法解析：报冲突");
                    return Err(ErrorResponse::new(ErrorDetail::new(
                        "config_conflict",
                        "配置文件在保存期间被外部修改为不可解析内容，请修复后重试（本次未写入）",
                    )));
                }
                Err(e) => {
                    // 首次尝试：盘上文件本来就坏，拒绝整份重写（零写盘）。
                    return Err(ErrorResponse::new(ErrorDetail::new(
                        "persist_failed",
                        format!("现有配置无法解析，拒绝覆盖：{e}"),
                    )));
                }
            }
        }
        let (next, outcome) = apply_patch(&base, patch).map_err(map_err)?;
        let persisted = matches!(outcome, PatchOutcome::Updated);
        if !persisted {
            // NoChange：本次 patch 在最新磁盘上没有变化；若基线原本落后于
            // 磁盘（外部修改已被 watcher 装配），仍要走 hook 同步那一代。
            let apply_status = if base != *current {
                after_hook.map(|h| h()).unwrap_or(ApplyStatus::NoSupervisor)
            } else {
                ApplyStatus::NoSupervisor
            };
            return Ok(PatchResponse {
                persisted,
                settings: settings_to_view_with_keys_and_model(&next, lookup, active_model_id),
                apply_status,
            });
        }

        // **合并写回**：保留现有文件里的注释与排版。
        let toml_text = next
            .to_toml_string_merging(target)
            .map_err(|e| ErrorResponse::new(ErrorDetail::new("persist_failed", e)))?;

        // 测试闸门：精确模拟「读取之后、rename 之前」的外部写入。
        if let Some(hook) = before_rename {
            hook();
        }

        // 乐观并发校验：rename 前磁盘**逐字**必须仍是本次基线。
        // 用原始文本比对（而非解析结果）：外部写入坏 TOML / 权限变化都能区分。
        let raw_now = match std::fs::read_to_string(target) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(ErrorResponse::new(ErrorDetail::new(
                    "persist_failed",
                    format!("校验现有配置失败：{e}"),
                )));
            }
        };
        if raw_now != baseline_raw {
            tracing::warn!(
                path = config_path,
                attempt,
                "保存期间配置被外部修改：重读并重放本次 patch"
            );
            if attempt == 2 {
                return Err(ErrorResponse::new(ErrorDetail::new(
                    "config_conflict",
                    "配置文件在保存期间被外部修改，请重试（本次未写入）",
                )));
            }
            continue;
        }

        // 写盘前创建父目录（首次保存时 `~/.config/live2d-ai/` 不存在也能成功）。
        if let Some(parent) = target.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| {
                ErrorResponse::new(ErrorDetail::new(
                    "persist_failed",
                    format!("create_dir_all {}: {e}", parent.display()),
                ))
            })?;
        }
        let tmp = plan_atomic_write(target, &toml_text)
            .map_err(|e| ErrorResponse::new(ErrorDetail::new("persist_failed", e)))?;
        if let Err(e) = std::fs::rename(&tmp, target) {
            let _ = std::fs::remove_file(&tmp);
            return Err(ErrorResponse::new(ErrorDetail::new(
                "persist_failed",
                format!("rename {}: {e}", tmp.display()),
            )));
        }
        let apply_status = after_hook.map(|h| h()).unwrap_or(ApplyStatus::NoSupervisor);
        return Ok(PatchResponse {
            persisted,
            settings: settings_to_view_with_keys_and_model(&next, lookup, active_model_id),
            apply_status,
        });
    }
    Err(ErrorResponse::new(ErrorDetail::new(
        "config_conflict",
        "配置文件在保存期间被外部修改，请重试（本次未写入）",
    )))
}

/// 解析 PATCH body → 应用 → 写盘（路由层入口）。
///
/// D-P0C：增加 `after_hook` 参数（dispatch 层传入，封装
/// `ServerContext::ensure_supervisor_after_patch`）；写盘成功时调用并
/// 把返回的 `apply_status` 注入响应。`after_hook = None` 时（老调用方/
/// 纯逻辑测试）回退到 `NoSupervisor`。
pub fn handle_patch(
    current: &AppSettings,
    body_str: &str,
    config_path: &str,
    after_hook: Option<&dyn Fn() -> ApplyStatus>,
    lookup: &dyn Fn(&str) -> Option<String>,
    active_model_id: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let body = match PatchBody::parse(body_str) {
        Ok(b) => b,
        Err(e) => {
            // 2026-09-11：解析失败也要留痕（过去只进 HTTP 响应体，日志里没有）。
            tracing::warn!(code = "invalid_payload", "PATCH body 解析失败：{e}");
            return error_response(StatusCode(400), "invalid_payload", e);
        }
    };
    // 段级三态**直接透传**：PatchBody 的 llm/tts 已经是
    // `Option<Option<LlmPatch>>` / `Option<Option<TtsPatch>>`，与
    // SettingsPatch 逐段同形（P5 起不再有 PatchLlmBody/PatchTtsBody 包装，
    // 也没有 clear_api_key 注入阶段）。
    let patch = SettingsPatch {
        llm: body.llm,
        tts: body.tts,
        persona: body.persona,
        action: body.action,
        // W7 任务：dev_mode 三态由 HTTP body 顶层字段提供（不走段级）。
        dev_mode: body.dev_mode,
    };
    match apply_and_write(
        current,
        &patch,
        config_path,
        after_hook,
        lookup,
        active_model_id,
    ) {
        Ok(resp) => {
            // 审计轨迹：「我改过设置」这件事本身要留痕（persisted=false 表示
            // 服务端认为是 no-op）。写盘失败的分支在下面打 warn。
            tracing::info!(
                persisted = resp.persisted,
                apply_status = ?resp.apply_status,
                "设置已应用"
            );
            json_response(StatusCode(200), &resp)
        }
        // 400 类错误统一映射。
        Err(e) if e.error.code == "config_conflict" => {
            tracing::warn!(
                code = "config_conflict",
                "设置写入冲突：外部修改插队，已拒绝写入"
            );
            error_response_from(StatusCode(409), e)
        }
        Err(e)
            if e.error.code == "url_invalid"
                || e.error.code == "invalid_env_name"
                || e.error.code == "invalid_payload" =>
        {
            tracing::warn!(
                code = e.error.code,
                status = 400,
                "设置写入被拒：{}",
                e.error.message
            );
            error_response_from(StatusCode(400), e)
        }
        // 500 类。
        Err(e) => {
            tracing::error!(
                code = e.error.code,
                status = 500,
                "设置写入失败：{}",
                e.error.message
            );
            error_response_from(StatusCode(500), e)
        }
    }
}

/// `/api/v1/settings/test/{llm,tts}` 子模块（拆分以控制文件行数）。
pub mod test_endpoints;

// 把 test 端点 handler 重新导出，保留外部 `use settings_routes::handle_test_*`
// 路径。`run_llm_test` / `timeout_to_duration` 仅在 `#[cfg(test)]` 内通过
// `super::*` 引用（非测试 build 下不会用）；这里统一允许告警以保持单一
// re-export 入口。
#[allow(unused_imports)]
pub use test_endpoints::{TestBody, TestOutcome, handle_test_llm, handle_test_tts};
#[cfg(test)]
pub use test_endpoints::{run_llm_test, timeout_to_duration};

/// 构造错误响应（detail.code → HTTP status 已在调用方决定）。
pub fn error_response(
    status: StatusCode,
    code: &'static str,
    message: impl Into<String>,
) -> Response<std::io::Cursor<Vec<u8>>> {
    json_response(status, &ErrorResponse::new(ErrorDetail::new(code, message)))
}

fn error_response_from(
    status: StatusCode,
    err: ErrorResponse,
) -> Response<std::io::Cursor<Vec<u8>>> {
    json_response(status, &err)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_llm_mode;
