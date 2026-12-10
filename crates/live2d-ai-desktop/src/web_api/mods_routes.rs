//! Mod 管理 HTTP API（节点 E5 补充，2026-08-30）。
//!
//! 职责：暴露 `GET /api/v1/mods`（带 `settings_spec` + `config`，rc.4 M2）、
//! `GET /api/v1/mods/{id}/config` 与 `POST /api/v1/mods/{id}/{action}`
//! （action ∈ enable/disable/restart/config/command），把 host 端 `ModRegistry` 的
//! 运行状态与可编辑配置透出给前端。
//!
//! 0.3.12 追加两条**文件夹清单**路由（与工厂列表严格分开）：
//! `GET /api/v1/mods/discovered`——只读预检工作目录 `mods/<id>/mod.toml`，
//! 不执行、不 spawn、不写盘；`POST /api/v1/mods/discovered`——点「进入」时
//! 把勾选写进 `mods.json`。工厂表仍是 0，文件夹永远不进 `GET /api/v1/mods`。
//!
//! 0.3.13：POST 在**勾选写盘成功之后**才按同一份扫描结果启动 `process` /
//! `with_app`（子进程表在 `ServerContext::folder_processes`），并结束未勾选
//! 的、本进程起过的那些进程；`GET` 与「刷新」仍然只读、不启动。
//!
//! `command`（产品级加强波次）是**一次性动作**通道（body
//! `{"command":"clear","args":{}}`）：与 `config` 的差别是它不改配置、
//! 也不重启 Mod，只让 Mod 执行一个有副作用的本地动作（如清空记忆库）。
//!
//! # 安全边界
//!
//! - GET /api/v1/mods 与 GET …/config：只读，Origin 校验不强制（CSRF 风险为 0）；
//!   **secret=true 的字段值永不出现在响应里**（`redacted_config`）。
//! - POST enable/disable/restart/config：mutating，需 loopback Origin；
//!   **仅当携带 body 时**才要求 application/json（`enable`/`disable` 是
//!   无 body 控制命令，浏览器 `fetch` 不带 Content-Type）——与
//!   [`crate::web_api::security::check_mutating_request`] 同一口径。
//!   校验复用 [`crate::web_api::security::is_allowed_origin`] /
//!   [`crate::web_api::security::is_json_content_type`] /
//!   [`crate::web_api::security::mutating_check_error_response`]。
//! - 监听本身仅 loopback（`start_server` 绑定 127.0.0.1）。
//! - ModError → 409 `{"error":{"code":"mod_error","message":...}}`；
//!   未知 id → 404 `{"error":{"code":"not_found","message":...}}`。

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use tiny_http::{Header, Method, Response, StatusCode};

use live2d_ai_mod_system::{ModSettingField, ModSettingsSpec};

use crate::folder_spawn::{ReconcileReport, StartFailure};
use crate::mod_registry::ModCommandError;
use crate::supervisor::performance_wiring::{
    MergeError, load_motion_bias, load_motion_rate, merge_director_motion_config,
};
use crate::web_api::ServerContext;
use crate::web_api::task_limit::TaskLimiter;

/// 路由前缀。
const MODS_LIST_PATH: &str = "/api/v1/mods";

/// Mod 管理路由前缀（用于 starts_with 判定）。
const MODS_PREFIX: &str = "/api/v1/mods/";

/// 0.3.12：文件夹清单的**只读 preflight**（`GET`）与「进入」时只记勾选（`POST`）。
///
/// 与 `GET /api/v1/mods` 分开：那个列表仍**只代表工厂**（Flutter 设置继续只看
/// 见已注册的运行时），文件夹行永远不进它。
pub(crate) const MODS_DISCOVERED_PATH: &str = "/api/v1/mods/discovered";

/// S6（2026-11-29）：协议 2 实例只读状态（DESIGN §3）。**协议 1 包不出现**。
const MODS_RUNTIME_PATH: &str = "/api/v1/mods/runtime";

/// 后台 Mod 生命周期动作的并发上限（enable / disable / restart / config 重启）。
///
/// 这些动作会起子进程、等启动观察窗；不设上限时，一次请求洪峰就是一次线程洪峰。
/// 超限回 429（可重试），不排队、不阻塞接受循环。
const MAX_CONCURRENT_MOD_OPS: usize = 8;
static MOD_OP_LIMITER: LazyLock<Arc<TaskLimiter>> =
    LazyLock::new(|| TaskLimiter::new(MAX_CONCURRENT_MOD_OPS));

/// 构造一个 JSON 响应（status + body；Content-Type application/json）。
fn ok_response(status: StatusCode, body: &str) -> Response<Cursor<Vec<u8>>> {
    Response::from_data(body.as_bytes().to_vec())
        .with_status_code(status)
        .with_header(
            Header::from_bytes(
                &b"Content-Type"[..],
                &b"application/json; charset=utf-8"[..],
            )
            .expect("Content-Type header"),
        )
        .with_header(
            Header::from_bytes(&b"Cache-Control"[..], &b"no-cache"[..])
                .expect("Cache-Control header"),
        )
}

/// 通用 JSON 错误响应。
fn json_error(status: StatusCode, code: &str, message: String) -> Response<Cursor<Vec<u8>>> {
    let body = serde_json::json!({"error": {"code": code, "message": message}}).to_string();
    ok_response(status, &body)
}

/// 处理 `/api/v1/mods*` 路由。
///
/// - 路径不属于本族 → `None`（交给后续 dispatch）。
/// - `GET /api/v1/mods` → 列举全部 Mod 状态。
/// - `POST /api/v1/mods/{id}/{action}`（action ∈ enable/disable/restart）→ 操作。
/// - 其它 `/api/v1/mods*` → 404。
pub fn handle_mods_route(
    ctx: &ServerContext,
    method: &Method,
    path: &str,
    body: &str,
    origin: Option<&str>,
    content_type: Option<&str>,
) -> Option<Response<Cursor<Vec<u8>>>> {
    // 非本族路径：交还 dispatch。
    if !path.starts_with(MODS_PREFIX) && path != MODS_LIST_PATH {
        return None;
    }

    // GET /api/v1/mods → 列举。
    if path == MODS_LIST_PATH {
        if *method == Method::Get {
            return Some(handle_mods_list(ctx));
        }
        // 其它方法 → 405。
        return Some(json_error(
            StatusCode(405),
            "method_not_allowed",
            "GET /api/v1/mods 仅支持 GET".to_string(),
        ));
    }

    // 0.3.12：工作目录 `mods/<id>/mod.toml` 的清单预检（只读）+ 勾选写回。
    if path == MODS_DISCOVERED_PATH {
        return Some(match *method {
            Method::Get => handle_discovered(ctx),
            Method::Post => handle_discovered_select(ctx, body, origin, content_type),
            _ => json_error(
                StatusCode(405),
                "method_not_allowed",
                "GET / POST /api/v1/mods/discovered".to_string(),
            ),
        });
    }

    // S6（2026-11-29）：协议 2 实例只读状态（GET）。与 GET /api/v1/mods 分开：
    // 后者只代表编译期工厂 + 已注册 Mod；运行中外置进程的握手段位在这里看。
    if path == MODS_RUNTIME_PATH {
        return Some(match *method {
            Method::Get => crate::web_api::mod_runtime::handle_status(ctx),
            _ => json_error(
                StatusCode(405),
                "method_not_allowed",
                "GET /api/v1/mods/runtime 仅支持 GET".to_string(),
            ),
        });
    }

    // /api/v1/mods/{id}/{action}
    let rest = path.strip_prefix(MODS_PREFIX)?;
    let mut parts = rest.split('/');
    let id = parts.next()?;
    let action = parts.next()?;
    // id 不含 `/`、action 后不得再有额外段。
    if id.is_empty() || action.is_empty() || parts.next().is_some() {
        return Some(json_error(
            StatusCode(404),
            "not_found",
            "未知 mod 路由".to_string(),
        ));
    }

    // GET /api/v1/mods/director/config → 导演两键**只读旁路**（0.4.4 rc.1）。
    // director 已退出工厂 / 注册表（rc4），不能走 registry.config；直接从同目录
    // mods.json 读 motion_bias / motion_rate（缺失 / 未知一律显示 normal）。
    if action == "config" && *method == Method::Get && id == "director" {
        return Some(handle_director_config_get(ctx));
    }

    // GET /api/v1/mods/{id}/config → 读取单个 Mod 配置（只读；secret 字段脱敏）。
    if action == "config" && *method == Method::Get {
        return Some(handle_mod_config_get(ctx, id));
    }

    // GET /api/v1/mods/{id}/state → 运行态快照（Wave 2）。
    if action == "state" && *method == Method::Get {
        return Some(handle_mod_state_get(ctx, id));
    }

    // 其余 action 仅 POST。
    if *method != Method::Post {
        return Some(json_error(
            StatusCode(405),
            "method_not_allowed",
            "POST /api/v1/mods/{id}/{action} 仅支持 POST".to_string(),
        ));
    }

    // Security：loopback Origin + application/json（**仅当携带 body 时**）。
    //
    // `enable` / `disable` 是**无 body 控制命令**：浏览器
    // `fetch('/api/v1/mods/{id}/enable', {method:'POST'})`（Flutter
    // `ModsApi.setEnabled` 正是这么发的）不带 Content-Type。旧实现无条件要
    // JSON CT → 前端「Mod 管理」的启停恒 415，等于整个 Mod 链路点不动。
    // 口径与 `security::check_mutating_request` 对齐：无 body 放行 CT，
    // Origin 才是真正的 CSRF 闸门（下一段仍严格校验）。
    if !body.is_empty() && !crate::web_api::security::is_json_content_type(content_type) {
        return Some(json_error(
            StatusCode(415),
            "unsupported_media_type",
            "Content-Type 必须为 application/json".to_string(),
        ));
    }
    if !crate::web_api::security::is_allowed_origin(origin, &ctx.security) {
        let err = match origin {
            Some(o) => crate::web_api::security::MutatingCheckError::BadOrigin {
                got: Some(o.to_string()),
            },
            None => crate::web_api::security::MutatingCheckError::NoOrigin,
        };
        return Some(crate::web_api::security::mutating_check_error_response(
            &err,
        ));
    }

    // POST /api/v1/mods/director/config → 导演两键**旁路**（0.4.4 rc.1）。
    // 放在 registry 查找 / enable / restart **之前**：director 不在工厂表，这里
    // 只合并 motion_bias / motion_rate；未知值 400 且**不写盘、不重载**；
    // 写盘失败 409 mod_error；成功 200 + request_reload（按句清洗器只在 reload
    // 时重读 mods.json）。**绝不写 enabled、绝不 restart、绝不注册 director。**
    if action == "config" && id == "director" {
        return Some(handle_director_config_post(ctx, body));
    }

    // 执行操作：借出 id。
    // - "enable"：body 可选携带 `{"config":{...}}`，有则 enable_with_config。
    // - "config"：body 必须携带 `{"config":{...}}`，reload_config + (enabled 则 restart)。
    // enable/disable/restart 的 id 参数是 `&'static str`：Box::leak 转换。
    // 未知 id 在 registry 内部以 ModError::Other 返回，下文映射为 404。
    let mut registry = lock_registry(ctx);

    if matches!(action, "enable" | "disable" | "restart")
        && !registry.contains(id)
        && installed_process_folder(id).is_some()
    {
        drop(registry);
        let body = serde_json::json!({"toggle": {"id":id,"enabled":action != "disable","restart":action == "restart"}});
        return Some(handle_discovered_select(
            ctx,
            &body.to_string(),
            origin,
            Some("application/json"),
        ));
    }

    if action == "config" && !registry.contains(id) {
        let Some(folder) = installed_process_folder(id) else {
            return Some(json_error(
                StatusCode(404),
                "not_found",
                format!("Mod {id} 未安装"),
            ));
        };
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
        let config = &parsed["config"];
        if !config.is_object() {
            return Some(json_error(
                StatusCode(400),
                "bad_request",
                "config 必须为对象".to_string(),
            ));
        }
        return Some(match registry.apply_raw_config_patch(id, config) {
            Ok(()) => {
                let manifest = registry.manifest_value();
                let entry = &manifest["mods"][id];
                let spec = installed_settings(&folder);
                let enabled = entry["enabled"] == true;
                drop(registry);
                if enabled {
                    let body =
                        serde_json::json!({"toggle":{"id":id,"enabled":true,"restart":true}});
                    return Some(handle_discovered_select(
                        ctx,
                        &body.to_string(),
                        origin,
                        Some("application/json"),
                    ));
                }
                ok_response(
                    StatusCode(200),
                    &serde_json::json!({
                        "ok": true,
                        "id": id,
                        "config": redacted_config(&entry["config"], spec.as_ref()),
                        "enabled": false,
                    })
                    .to_string(),
                )
            }
            Err(e) => json_error(StatusCode(409), "persist_failed", e.to_string()),
        });
    }

    // "command" action（产品级加强波次）：一次性动作，不改配置、不重启 Mod。
    //
    // body：`{"command":"clear","args":{…}}`；`args` 可省（缺省 `{}`）。
    // 状态码：200 ok / 400 坏 body / 404 不在注册表 / 409 不支持或执行失败
    //（`unsupported_command` / `command_failed`）/ 503 未启用或正忙（可重试）。
    if action == "command" {
        let installed = !registry.contains(id);
        if installed && installed_process_folder(id).is_none() {
            drop(registry);
            return Some(json_error(
                StatusCode(404),
                "not_found",
                format!("Mod {id} 不在注册表"),
            ));
        }
        let parsed = match serde_json::from_str::<serde_json::Value>(body) {
            Ok(v) => v,
            Err(e) => {
                drop(registry);
                return Some(json_error(
                    StatusCode(400),
                    "bad_request",
                    format!("无效 JSON body：{e}"),
                ));
            }
        };
        let command = parsed
            .get("command")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(command) = command else {
            drop(registry);
            return Some(json_error(
                StatusCode(400),
                "bad_request",
                "body 必须包含非空 \"command\" 字段".to_string(),
            ));
        };
        let args = parsed
            .get("args")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let result = if installed {
            drop(registry);
            crate::mod_external::call_process(
                id,
                "command",
                serde_json::json!({"command": command, "args": args}),
            )
            .unwrap_or_else(|| {
                Err(live2d_ai_mod_protocol::ProtocolError::new(
                    "command_unavailable",
                    "功能包尚未运行",
                ))
            })
            .map_err(|error| match error.code.as_str() {
                "unsupported_command" => ModCommandError::Unsupported(command.to_string()),
                "command_unavailable" => ModCommandError::Unavailable,
                _ => ModCommandError::Failed(error.message),
            })
        } else {
            registry.command(id, command, &args)
        };
        return Some(match result {
            Ok(value) => ok_response(
                StatusCode(200),
                &serde_json::json!({"ok": true, "result": value}).to_string(),
            ),
            Err(ModCommandError::Unsupported(c)) => json_error(
                StatusCode(409),
                "unsupported_command",
                format!("Mod {id} 不支持命令：{c}"),
            ),
            Err(ModCommandError::Unavailable) => json_error(
                StatusCode(503),
                "command_unavailable",
                format!("Mod {id} 未启用或正忙，可重试"),
            ),
            Err(ModCommandError::Failed(m)) => json_error(
                StatusCode(409),
                "command_failed",
                format!("Mod {id} 命令失败：{m}"),
            ),
        });
    }
    let id_static: &'static str = Box::leak(id.to_string().into_boxed_str());

    // "config" action：**reload_config 仍然同步**（纯内存 + 一次原子写盘，
    // 毫秒级），只有随后的 restart 挪到后台线程——restart 会 stop + start，
    // 而 start 里那个「立刻退出」观察窗（以及首次建 venv）会拖住 tiny_http
    // 唯一的接受循环（2026-10-09 计划书 §4）。
    if action == "config" {
        // POST /api/v1/mods/{id}/config：body 必须 {"config":{...}}。
        let parsed = match serde_json::from_str::<serde_json::Value>(body) {
            Ok(v) => v,
            Err(e) => {
                drop(registry);
                return Some(json_error(
                    StatusCode(400),
                    "bad_request",
                    format!("无效 JSON body：{e}"),
                ));
            }
        };
        let Some(config) = parsed.get("config") else {
            drop(registry);
            return Some(json_error(
                StatusCode(400),
                "bad_request",
                "body 必须包含 \"config\" 字段".to_string(),
            ));
        };
        let enabled = registry.is_enabled(id_static);
        // S-003（2026-10-16）：存在性判定挪到**调用前**。从前 404 与「写盘失败」
        // 都走 `ModError::Other`，一律回 404 not_found——于是磁盘满 / 只读目录时
        // 用户看到的是「Mod 不存在」。现在 404 只留给真的不在册。
        let known = registry.contains(id_static);
        let reload_result = registry.reload_config(id_static, config.clone());
        drop(registry);
        match reload_result {
            Ok(()) => {
                // **T2（2026-10-13 执行单）：配置落盘成功后热重载 supervisor**。
                //
                // 为什么必须有这一句：核心第二路按句清洗器（含
                // `mods.director.config.motion_bias` 表演倾向）**只在 supervisor
                // 重载时**重读一次 mods.json（见 supervisor/performance_wiring.rs
                // 的 load_motion_bias 与 supervisor/reload.rs 的
                // build_sentence_cleaner）。从前这里只重启 Mod，清洗器一直用旧档
                // ——用户改了「表演倾向」、卡片也回了 202，行为却不变。重载是
                // **热重载**：不重启进程，本地 TTS 子进程也不受影响（reload 只重建
                // 配置与 client）。
                // request_reload() 在槽位为空时是安全的 no-op（纯控制平面场景）。
                ctx.request_reload();
                tracing::info!(
                    target: "mod",
                    mod_id = id,
                    "Mod 配置已落盘，已触发 supervisor 热重载（按句清洗器重建）"
                );
                if enabled {
                    // 配置已落内存 + 落盘；restart 交后台，立刻回执。
                    // 后台已满/线程起不来时如实回 429：配置已保存，重启可重试。
                    if spawn_mod_op(ctx, id_static, ModOp::Restart).is_err() {
                        return Some(json_error(
                            StatusCode(429),
                            "mod_op_busy",
                            "配置已保存，但后台重启繁忙（并发上限）；请稍后重试重启".to_string(),
                        ));
                    }
                    return Some(accepted_response());
                }
                return Some(ok_response(
                    StatusCode(200),
                    r#"{"ok":true,"enabled":false}"#,
                ));
            }
            Err(live2d_ai_mod_system::ModError::Other(_)) if !known => {
                return Some(json_error(
                    StatusCode(404),
                    "not_found",
                    format!("Mod {id} 不在注册表"),
                ));
            }
            Err(e) => {
                return Some(json_error(StatusCode(409), "mod_error", e.to_string()));
            }
        }
    }

    // enable / disable / restart：**全部异步**。
    //
    // 这三条都会碰 Mod 的生命周期（start_one / shutdown），而 local-tts 的
    // start 还要等一个「立刻退出」观察窗、首次甚至要装依赖。从前它们跑在
    // tiny_http 的单线程接受循环里 ⇒ 这段时间整个页面都不应答。现在：同步只做
    // **存在性**判定（快），动作丢后台线程，立刻回 202 + pending=true ——
    // **不把「还在启动」写成成功**：前端据此轮询 GET /api/v1/mods，看到
    // running / failed 才下结论；失败时 last_error 带脚本输出。
    let known = registry.contains(id_static);
    drop(registry);
    if !known {
        return Some(json_error(
            StatusCode(404),
            "not_found",
            format!("Mod {id} 不在注册表"),
        ));
    }
    let op = match action {
        "enable" => {
            // body 可选 {"config":{...}}。
            let parsed = serde_json::from_str::<serde_json::Value>(body).ok();
            ModOp::Enable(parsed.as_ref().and_then(|v| v.get("config")).cloned())
        }
        "disable" => ModOp::Disable,
        "restart" => ModOp::Restart,
        _ => {
            return Some(json_error(
                StatusCode(404),
                "not_found",
                format!("未知 action：{action}"),
            ));
        }
    };
    if spawn_mod_op(ctx, id_static, op).is_err() {
        return Some(json_error(
            StatusCode(429),
            "mod_op_busy",
            "Mod 后台动作繁忙（并发上限）；请稍后重试".to_string(),
        ));
    }
    Some(accepted_response())
}

/// 一条要在**后台线程**里跑的 Mod 生命周期动作（2026-10-09）。
enum ModOp {
    /// enable，可带一份 config（= 先 reload_config 再 enable）。
    Enable(Option<serde_json::Value>),
    Disable,
    Restart,
}

/// 把一条 Mod 生命周期动作丢进后台线程，**不阻塞接受循环**。
///
/// 返回 Err(()) = 并发上限已满或线程启动失败：调用方必须回 429（可重试），
/// **不能**假装 202 受理。permis 随线程结束自动归还（panic 也归还）。
///
/// 结果落在 ModRegistry 自己的状态机里（Starting → Running / Failed），
/// 失败原因在 last_error；本函数只额外留一行日志（否则「点了没反应」在
/// 排障时一片空白）。锁毒化照旧降级（into_inner），不 panic。
fn spawn_mod_op(ctx: &ServerContext, id: &'static str, op: ModOp) -> Result<(), ()> {
    let Some(permit) = MOD_OP_LIMITER.try_acquire() else {
        tracing::warn!(
            target: "mod",
            "Mod 后台动作已满（上限 {MAX_CONCURRENT_MOD_OPS}）：{id}"
        );
        return Err(());
    };
    let registry = std::sync::Arc::clone(&ctx.mod_registry);
    let spawned = std::thread::Builder::new()
        .name("mod-op".to_string())
        .spawn(move || {
            let _permit = permit;
            let mut reg = match registry.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            let result = match op {
                ModOp::Enable(Some(config)) => reg.enable_with_config(id, config),
                ModOp::Enable(None) => reg.enable(id),
                ModOp::Disable => reg.disable(id),
                ModOp::Restart => reg.restart(id),
            };
            if let Err(e) = result {
                tracing::warn!(target: "mod", mod_id = id, "后台 Mod 操作失败：{e}");
            }
        });
    if let Err(err) = spawned {
        tracing::error!(target: "mod", "Mod 后台动作线程启动失败：{err}");
        return Err(());
    }
    Ok(())
}

/// 202 Accepted + pending=true：动作已受理、**还没生效**。
///
/// 刻意不是 200「成功」：enable 只是把 Mod 标成 Starting 并丢进后台，
/// 它到底起没起来要等轮询 GET /api/v1/mods。
fn accepted_response() -> Response<Cursor<Vec<u8>>> {
    ok_response(StatusCode(202), r#"{"ok":true,"pending":true}"#)
}

/// 取 `mod_registry` 锁：**锁毒化不 panic**。
///
/// 口径与既有前置路由的门禁读完全一致（F-0006-03）：
/// Mod 侧一次 panic 只应把这把锁降级成「拿到旧快照」，**不应**在
/// `run_request_loop`（裸 for 循环，无 catch_unwind）上再 panic 一次 ——
/// 那会把整个 HTTP 面**永久**打死，而不是退化成一次失败响应。
fn lock_registry(
    ctx: &ServerContext,
) -> std::sync::MutexGuard<'_, crate::mod_registry::ModRegistry> {
    match ctx.mod_registry.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(), // 锁中毒不 panic：读快照即可。
    }
}

/// 列举全部 Mod 状态 + 可编辑配置（rc.4 M2）：
/// `{"mods":[{"id","name","version","api_version","status","enabled","config","settings_spec"}]}`。
///
/// - `config`：该 Mod 当前 namespaced 配置；`secret=true` 的字段被剥掉（脱敏）；
/// - `settings_spec`：schema，无注册时为 `null`（旧 Mod 只显示开关）。
fn handle_mods_list(ctx: &ServerContext) -> Response<Cursor<Vec<u8>>> {
    let registry = lock_registry(ctx);
    let mut mods: Vec<serde_json::Value> = registry
        .list()
        .iter()
        .map(|(desc, status, enabled)| {
            let spec = registry.settings_spec(desc.id);
            let config = registry
                .config(desc.id)
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
            serde_json::json!({
                "id": desc.id,
                "name": desc.name,
                "version": desc.version,
                "api_version": desc.api_version,
                "status": status.as_str(),
                // 2026-10-09：失败原因**带出来**（含脚本 stderr 的尾巴）。
                // 只给 status="failed" 的话，用户看不到脚本到底说了什么，
                // 而「立刻退出 = Failed」的整条口径就是为了让他看到那句话。
                "last_error": registry.last_error(desc.id),
                "enabled": enabled,
                "config": redacted_config(&config, spec),
                "settings_spec": spec.map(spec_json).unwrap_or(serde_json::Value::Null),
            })
        })
        .collect();
    let roots = crate::host_layout::current_mods_scan_roots();
    let manifest = registry.manifest_value();
    let rows = crate::mods_scan_multi::scan_across(&roots, &registry.ids());
    drop(registry);
    for row in rows {
        if row.protocol != "2" || !row.dir.join("settings.json").is_file() {
            continue;
        }
        let spec = installed_settings(&row.dir);
        let entry = &manifest["mods"][&row.id];
        let enabled = entry["enabled"] == true;
        let alive = crate::mod_external::proc_alive(&row.id) == Some(true);
        mods.push(serde_json::json!({
            "id": row.id, "name": row.name, "version": row.version, "api_version": row.api_version,
            "enabled": enabled, "status": if alive { "running" } else if enabled { "failed" } else { "disabled" },
            "config": redacted_config(&entry["config"], spec.as_ref()), "settings_spec": spec,
            "last_error": row.reason,
        }));
    }
    let body = serde_json::json!({"mods": mods}).to_string();
    ok_response(StatusCode(200), &body)
}

/// `GET /api/v1/mods/director/config`：导演两键的**只读快照**（0.4.4 rc.1）。
///
/// director 不在注册表里，所以不经 registry；直接读同目录 `mods.json` 的
/// `mods.director.config.motion_bias` / `motion_rate`（缺失 / 未知 = normal）。
/// 只读、**不重载**：前端刷新设置面板时显示当前生效值用。
fn handle_director_config_get(ctx: &ServerContext) -> Response<Cursor<Vec<u8>>> {
    let config_path = ctx.status_ctx.config_path.as_str();
    let body = serde_json::json!({
        "id": "director",
        "config": {
            "motion_bias": load_motion_bias(config_path).as_str(),
            "motion_rate": load_motion_rate(config_path).as_str(),
        },
    })
    .to_string();
    ok_response(StatusCode(200), &body)
}

/// `POST /api/v1/mods/director/config`：只合并导演两键（0.4.4 rc.1）。
///
/// body 必须是 `{"config":{...}}`（坏 body / 非对象 config → 400）。合并与
/// 白名单校验在 [`merge_director_motion_config`]：未知值 → 400（**不写盘、
/// 不重载**）；坏 JSON / 写盘失败 → 409 `mod_error`。成功 200
/// `{"ok":true,"enabled":false}` 并触发 supervisor 热重载（清洗器重读两键）。
/// **不写 enabled、不 restart、不碰工厂 / 注册表**。
fn handle_director_config_post(ctx: &ServerContext, body: &str) -> Response<Cursor<Vec<u8>>> {
    let parsed = match serde_json::from_str::<serde_json::Value>(body) {
        Ok(value) => value,
        Err(err) => {
            return json_error(
                StatusCode(400),
                "bad_request",
                format!("无效 JSON body：{err}"),
            );
        }
    };
    let Some(config) = parsed.get("config").filter(|value| value.is_object()) else {
        return json_error(
            StatusCode(400),
            "bad_request",
            "body 必须包含对象 \"config\" 字段".to_string(),
        );
    };
    match merge_director_motion_config(&ctx.status_ctx.config_path, config) {
        Ok(()) => {
            // 两键只在 supervisor 重载时生效（按句清洗器重建）：与既有 Mod config
            // POST 同一条控制面（只热重载，不 restart 进程 / Mod）。
            ctx.request_reload();
            tracing::info!(
                target: "mod",
                mod_id = "director",
                "导演两键已落盘，已触发 supervisor 热重载（按句清洗器重建）"
            );
            ok_response(StatusCode(200), r#"{"ok":true,"enabled":false}"#)
        }
        Err(MergeError::InvalidValue(message)) => {
            json_error(StatusCode(400), "bad_request", message)
        }
        Err(MergeError::Storage(message)) => json_error(StatusCode(409), "mod_error", message),
    }
}

/// `GET /api/v1/mods/{id}/config`：只读返回单个 Mod 配置（secret 字段脱敏）。
fn handle_mod_config_get(ctx: &ServerContext, id: &str) -> Response<Cursor<Vec<u8>>> {
    let registry = lock_registry(ctx);
    let Some(config) = registry.config(id) else {
        if let Some(folder) = installed_process_folder(id) {
            let entry = registry.manifest_value()["mods"][id].clone();
            let spec = installed_settings(&folder);
            return ok_response(
                StatusCode(200),
                &serde_json::json!({
                    "id": id,
                    "config": redacted_config(&entry["config"], spec.as_ref()),
                    "settings_spec": spec,
                })
                .to_string(),
            );
        }
        return json_error(StatusCode(404), "not_found", format!("Mod {id} 不在注册表"));
    };
    let redacted = redacted_config(config, registry.settings_spec(id));
    ok_response(
        StatusCode(200),
        &serde_json::json!({"id": id, "config": redacted}).to_string(),
    )
}

/// `GET /api/v1/mods/{id}/state`：Mod 的**只读运行态**（Wave 2）。
///
/// 在 `ModRuntime::state_json`（`live2d-ai-mod-system`）之前，Mod 的内部状态
/// 只能从日志里看——「Mod 里跑了一套状态机、界面上什么也看不见」。
/// 本路由把它变成可测面：`wallpaper` 的当前决策、`pet-desktop` 的口型 / 窗口态
/// 都从这里出去，前端与集成测试用同一个面。
///
/// 状态码语义（**刻意区分 404 与 503**）：
/// - 未知 id → `404 not_found`（这个 Mod 根本不在注册表）；
/// - 在册但取不到快照 → `503 state_unavailable`——三种成因都归它：未启用 /
///   本 Mod 没实现 `state_json` / Mod worker 正持 runtime 锁。
///   前端据此显示「暂时读不到」而**不是**「这个 Mod 不存在」。
///
/// 只读，故与 `config` GET 同口径**不校验 Origin**（GET 无副作用）；
/// 返回体里的 state 由各 Mod 自行脱敏（契约见 `ModRuntime::state_json` 头注）。
fn handle_mod_state_get(ctx: &ServerContext, id: &str) -> Response<Cursor<Vec<u8>>> {
    let registry = lock_registry(ctx);
    if !registry.contains(id) {
        drop(registry);
        if installed_process_folder(id).is_some() {
            let state = crate::mod_external::call_process(id, "state", serde_json::Value::Null);
            if let Some(Ok(state)) = state {
                return ok_response(
                    StatusCode(200),
                    &serde_json::json!({
                        "id": id, "enabled": true, "state": state
                    })
                    .to_string(),
                );
            }
            return json_error(
                StatusCode(503),
                "state_unavailable",
                format!("Mod {id} 当前无状态"),
            );
        }
        return json_error(StatusCode(404), "not_found", format!("Mod {id} 不在注册表"));
    }
    let enabled = registry.is_enabled(id);
    match registry.runtime_state(id) {
        Some(state) => ok_response(
            StatusCode(200),
            &serde_json::json!({"id": id, "enabled": enabled, "state": state}).to_string(),
        ),
        None => json_error(
            StatusCode(503),
            "state_unavailable",
            format!("Mod {id} 运行态当前不可读（未启用 / 未实现 state_json / worker 正忙）"),
        ),
    }
}

fn installed_process_folder(id: &str) -> Option<PathBuf> {
    let root = crate::host_layout::current_mods_scan_roots()
        .into_iter()
        .next()?;
    crate::mod_external::installed_package_dir(&root, id).ok()
}

fn installed_settings(folder: &std::path::Path) -> Option<ModSettingsSpec> {
    use std::io::Read;
    let path = folder.join("settings.json").canonicalize().ok()?;
    if !path.starts_with(folder.canonicalize().ok()?) {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(128 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    let spec: ModSettingsSpec = serde_json::from_slice(&bytes).ok()?;
    spec.validate().ok()?;
    Some(spec)
}

/// `GET /api/v1/mods/discovered`：工作目录 `mods/` 的只读清单预检（0.3.12）。
///
/// 只读：**不执行** `entry` / `launch.program`、不 spawn、不写盘（0.3.13 的
/// POST 必须等勾选写盘成功才启动）。文件夹行**不**塞进
/// `GET /api/v1/mods`（那个列表仍只代表工厂）。
///
/// 每行带 `enabled`（`mods.json` 里是否启用）与 `launch_mode`（process → `with_app`、
/// launcher 取清单 mode、不可用为 null）。
fn handle_discovered(ctx: &ServerContext) -> Response<Cursor<Vec<u8>>> {
    handle_discovered_at(ctx, &crate::host_layout::current_mods_scan_roots())
}

/// 与 handle_discovered 同一段逻辑；`roots` 可注入（测试用临时目录）。
/// 0.4.0 rc.1：cwd 的 `mods/` 在前、exe 目录的在后，同一 id 以 cwd 为准。
fn handle_discovered_at(ctx: &ServerContext, roots: &[PathBuf]) -> Response<Cursor<Vec<u8>>> {
    let (registered, manifest) = {
        let registry = lock_registry(ctx);
        (registry.ids(), registry.manifest_value())
    };
    let rows = crate::mods_scan_multi::scan_across(roots, &registered);
    let mut body = crate::mods_scan::discovered_json(&rows, &manifest);
    if let Some(items) = body["discovered"].as_array_mut() {
        for (item, row) in items.iter_mut().zip(&rows) {
            item["can_uninstall"] = serde_json::json!(roots.first().is_some_and(|root| {
                !registered.contains(&row.id.as_str())
                    && crate::mod_external::installed_package_dir(root, &row.id)
                        .is_ok_and(|dir| dir == row.dir)
            }));
        }
    }
    let body = body.to_string();
    ok_response(StatusCode(200), &body)
}

/// `POST /api/v1/mods/discovered`：先写勾选，再启动 / 结束文件夹进程（0.3.13）。
///
/// body：`{"enabled":["id",…]}`（可选文件夹 id 的子集；空数组 = 全不勾）。
/// 服务端**重新扫描**决定哪些文件夹 id 可写，只覆写这些 id 的 `enabled`；写盘
/// 成功后才按同一份扫描结果启动 `process` / `with_app`，并结束不再勾选的本进程
/// 起过的那些进程（`on_demand` 只记勾选）。状态码：200（ok / changed /
/// selectable / started / stopped / failed）/ 400 / 409 `persist_failed` / 415 / 403。
pub(crate) fn handle_discovered_select(
    ctx: &ServerContext,
    body: &str,
    origin: Option<&str>,
    content_type: Option<&str>,
) -> Response<Cursor<Vec<u8>>> {
    discovered_select_with_root(
        ctx,
        &crate::host_layout::current_mods_scan_roots(),
        body,
        origin,
        content_type,
    )
}

/// 与 handle_discovered_select 同一段逻辑；`roots` 可注入（测试用临时目录）。
fn discovered_select_with_root(
    ctx: &ServerContext,
    roots: &[PathBuf],
    body: &str,
    origin: Option<&str>,
    content_type: Option<&str>,
) -> Response<Cursor<Vec<u8>>> {
    if !crate::web_api::security::is_json_content_type(content_type) {
        return json_error(
            StatusCode(415),
            "unsupported_media_type",
            "Content-Type 必须为 application/json".to_string(),
        );
    }
    if !crate::web_api::security::is_allowed_origin(origin, &ctx.security) {
        let err = match origin {
            Some(origin) => crate::web_api::security::MutatingCheckError::BadOrigin {
                got: Some(origin.to_string()),
            },
            None => crate::web_api::security::MutatingCheckError::NoOrigin,
        };
        return crate::web_api::security::mutating_check_error_response(&err);
    }
    let parsed = match serde_json::from_str::<serde_json::Value>(body) {
        Ok(value) => value,
        Err(err) => {
            return json_error(
                StatusCode(400),
                "bad_request",
                format!("无效 JSON body：{err}"),
            );
        }
    };
    let _selection = ctx.folder_processes.lock_selection();
    let mods_root = roots
        .first()
        .cloned()
        .unwrap_or_else(|| PathBuf::from("mods"));
    if let Some(uninstall) = parsed.get("uninstall") {
        let Some(id) = uninstall
            .as_str()
            .filter(|_| parsed.get("install").is_none())
        else {
            return json_error(
                StatusCode(400),
                "bad_request",
                "请指定要卸载的单个包 ID".to_string(),
            );
        };
        return uninstall_discovered(ctx, &mods_root, id);
    }
    let toggle = parsed.get("toggle").and_then(|value| {
        Some((
            value["id"].as_str()?,
            value["enabled"].as_bool()?,
            value["restart"] == true,
        ))
    });
    let existing;
    let enabled = if let Some((id, enabled, _)) = toggle {
        if crate::mod_external::installed_package_dir(&mods_root, id).is_err() {
            return json_error(StatusCode(404), "not_found", format!("Mod {id} 未安装"));
        }
        existing = lock_registry(ctx).manifest_value();
        let mut selected: Vec<_> = existing["mods"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(key, value)| key.as_str() != id && value["enabled"] == true)
            .map(|(key, _)| serde_json::json!(key))
            .collect();
        if enabled {
            selected.push(serde_json::json!(id));
        }
        selected
    } else if let Some(enabled) = parsed.get("enabled").and_then(serde_json::Value::as_array) {
        enabled.clone()
    } else {
        return json_error(
            StatusCode(400),
            "bad_request",
            "body 必须包含字符串数组「enabled」".to_string(),
        );
    };
    let mut selected: Vec<String> = Vec::with_capacity(enabled.len());
    for item in &enabled {
        let Some(id) = item.as_str() else {
            return json_error(
                StatusCode(400),
                "bad_request",
                "body 必须包含字符串数组「enabled」".to_string(),
            );
        };
        selected.push(id.to_string());
    }

    let installed = if let Some(source) = parsed.get("install") {
        match source
            .as_str()
            .filter(|value| Path::new(value).is_absolute())
        {
            Some(path) => match crate::mod_external::install_package(&mods_root, Path::new(path)) {
                Ok(dir) => Some(dir),
                Err(reason) => return json_error(StatusCode(400), "install_failed", reason),
            },
            None => {
                return json_error(
                    StatusCode(400),
                    "install_failed",
                    "需要功能包的绝对路径".to_string(),
                );
            }
        }
    } else {
        None
    };
    let installed_id = installed.as_ref().and_then(|dir| dir.file_name()?.to_str());

    // 勾选先落盘：失败 409 且**不启动任何进程**（执行单 §30）。
    let (rows, selectable, changed) = {
        let registry = lock_registry(ctx);
        let registered = registry.ids();
        let rows = crate::mods_scan_multi::scan_across(roots, &registered);
        if let (Some(id), Some(dir)) = (installed_id, installed.as_ref()) {
            let row = rows.iter().find(|row| row.id == id && &row.dir == dir);
            if !row.is_some_and(|row| row.selectable) {
                let reason = row
                    .and_then(|row| row.reason.clone())
                    .unwrap_or_else(|| "宿主无法加载该清单".to_string());
                return json_error(
                    StatusCode(400),
                    "install_failed",
                    rollback_install_files(&mods_root, id, reason),
                );
            }
        }
        let selectable: Vec<String> = rows
            .iter()
            .filter(|row| row.selectable)
            .map(|row| row.id.clone())
            .collect();
        let changed = match registry.persist_folder_selection(&selectable, &selected) {
            Ok(changed) => changed,
            Err(err) => {
                let reason = err.to_string();
                let reason = match installed_id {
                    Some(id) => rollback_install_files(&mods_root, id, reason),
                    None => reason,
                };
                return json_error(StatusCode(409), "persist_failed", reason);
            }
        };
        (rows, selectable, changed)
    };

    // 启动失败只进 failed；勾选已经落盘，HTTP 仍是 200。
    if let Some((id, _, true)) = toggle {
        crate::mod_external::stop_installed(id);
    }
    let mut report = reconcile_discovered(ctx, &rows, &selected);
    if let Some((id, true, _)) = toggle
        && let Some(failure) = report.failed.iter().find(|failure| failure.id == id)
    {
        let restored: Vec<_> = selected
            .iter()
            .filter(|selected| selected.as_str() != id)
            .cloned()
            .collect();
        if let Err(error) = lock_registry(ctx).persist_folder_selection(&selectable, &restored) {
            return json_error(
                StatusCode(409),
                "start_failed",
                format!("{}；恢复启用状态失败：{error}", failure.reason),
            );
        }
        return json_error(StatusCode(409), "start_failed", failure.reason.clone());
    }
    if let Some(id) = installed_id
        && let Some(failure) = report.failed.iter_mut().find(|failure| failure.id == id)
    {
        match lock_registry(ctx).clear_folder_selection(id) {
            Ok(()) => {
                failure.reason =
                    rollback_install_files(&mods_root, id, std::mem::take(&mut failure.reason));
            }
            Err(err) => failure
                .reason
                .push_str(&format!("；清除启用记录失败：{err}")),
        }
    }
    let failed: Vec<serde_json::Value> = report
        .failed
        .iter()
        .map(|failure| serde_json::json!({"id": &failure.id, "reason": &failure.reason}))
        .collect();
    let body = serde_json::json!({
        "ok": true,
        "changed": changed,
        "selectable": selectable.len(),
        "started": report.started,
        "stopped": report.stopped,
        "enabled": toggle.map(|(_, enabled, _)| enabled),
        "failed": failed,
    })
    .to_string();
    ok_response(StatusCode(200), &body)
}

fn rollback_install_files(root: &Path, id: &str, reason: String) -> String {
    match crate::mod_external::uninstall_package(root, id) {
        Ok(()) => reason,
        Err(err) => format!("{reason}；回滚安装文件失败：{err}"),
    }
}

fn uninstall_discovered(ctx: &ServerContext, root: &Path, id: &str) -> Response<Cursor<Vec<u8>>> {
    if let Err(reason) = crate::mod_external::installed_package_dir(root, id) {
        return json_error(StatusCode(400), "uninstall_failed", reason);
    }
    {
        let registry = lock_registry(ctx);
        if registry.ids().contains(&id) {
            return json_error(
                StatusCode(400),
                "uninstall_failed",
                "此 ID 属于已注册的 Mod".to_string(),
            );
        }
        if let Err(err) = registry.clear_folder_selection(id) {
            return json_error(StatusCode(409), "persist_failed", err.to_string());
        }
    }
    ctx.folder_processes.stop(id);
    crate::mod_external::stop_installed(id);
    match crate::mod_external::uninstall_package(root, id) {
        Ok(()) => ok_response(StatusCode(200), r#"{"ok":true}"#),
        Err(reason) => json_error(StatusCode(400), "uninstall_failed", reason),
    }
}

fn reconcile_discovered(
    ctx: &ServerContext,
    rows: &[crate::mods_scan::DiscoveredMod],
    selected: &[String],
) -> ReconcileReport {
    let mut report = ctx
        .folder_processes
        .reconcile(&desired_spawns(rows, selected));
    let protocol_host =
        crate::mod_external::Protocol2Host::new(Arc::clone(&ctx.mod_runtime), ctx.security.port);
    let (started, stopped, failed) =
        crate::mod_external::reconcile_protocol(rows, selected, &protocol_host);
    report.started.extend(started);
    report.stopped.extend(stopped);
    report.failed.extend(
        failed
            .into_iter()
            .map(|(id, reason)| StartFailure { id, reason }),
    );
    report
}

/// Protocol 2 hello needs the same listener, so do not wait for Mod startup
/// on the HTTP accept loop.
#[cfg(windows)]
pub(super) fn resume_discovered_on_start(ctx: &ServerContext) {
    let ctx = ctx.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("mod-restore".into())
        .spawn(move || {
            resume_discovered_at(&ctx, &crate::host_layout::current_mods_scan_roots());
        })
    {
        tracing::warn!(target: "mod", %error, "无法启动功能包恢复任务");
    }
}

#[cfg(any(windows, all(test, unix)))]
fn resume_discovered_at(ctx: &ServerContext, roots: &[PathBuf]) {
    let _selection = ctx.folder_processes.lock_selection();
    let (registered, manifest) = {
        let registry = lock_registry(ctx);
        (registry.ids(), registry.manifest_value())
    };
    let Some(options) = manifest["mods"].as_object() else {
        return;
    };
    let selected: Vec<String> = options
        .iter()
        .filter(|(_, slot)| slot["enabled"].as_bool() == Some(true))
        .map(|(id, _)| id.clone())
        .collect();
    if selected.is_empty() || ctx.shutdown.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let rows = crate::mods_scan_multi::scan_across(roots, &registered);
    for failure in reconcile_discovered(ctx, &rows, &selected).failed {
        tracing::warn!(target: "mod", mod_id = failure.id, reason = failure.reason, "功能包恢复失败");
    }
}

/// 本次希望运行的文件夹 Mod：可选 + 勾选 + 启动类别。
///
/// `process` 在扫描阶段已归一为 `with_app`；`launcher` 的 `on_demand` 不启动
/// （执行单 §13：只记勾选）。勾选里的未知 / 不可选 id 一律忽略。
fn desired_spawns(
    rows: &[crate::mods_scan::DiscoveredMod],
    selected: &[String],
) -> Vec<crate::folder_spawn::DesiredSpawn> {
    rows.iter()
        .filter(|row| row.selectable)
        .filter(|row| row.protocol.is_empty())
        .filter(|row| selected.iter().any(|id| id == &row.id))
        .filter(|row| row.launch_mode.as_deref() == Some("with_app"))
        .filter_map(|row| {
            Some(crate::folder_spawn::DesiredSpawn {
                id: row.id.clone(),
                dir: row.dir.clone(),
                program: row.program.clone()?,
            })
        })
        .collect()
}

/// 把 `ModSettingsSpec` 序列化成前端表单契约（`kind` 标签判类型）。
fn spec_json(spec: &ModSettingsSpec) -> serde_json::Value {
    serde_json::json!({
        "mod_id": spec.mod_id,
        "title": spec.title,
        "version": spec.version,
        "fields": spec.fields.iter().map(field_json).collect::<Vec<_>>(),
    })
}

/// 单字段 schema（`kind` ∈ bool/string/number/select）。
fn field_json(field: &ModSettingField) -> serde_json::Value {
    match field {
        ModSettingField::Bool {
            key,
            label,
            default,
        } => serde_json::json!({"kind":"bool","key":key,"label":label,"default":default}),
        // default 可选：前端把它用作 config 缺该键时的表单初值
        // （ModSettingField.fromJson 一律读 default，四种 kind 同款）。
        ModSettingField::String {
            key,
            label,
            secret,
            default,
        } => serde_json::json!({
            "kind": "string",
            "key": key,
            "label": label,
            "secret": secret,
            "default": default,
        }),
        ModSettingField::Number {
            key,
            label,
            min,
            max,
        } => serde_json::json!({"kind":"number","key":key,"label":label,"min":min,"max":max}),
        ModSettingField::Select {
            key,
            label,
            options,
            default,
        } => serde_json::json!({
            "kind": "select",
            "key": key,
            "label": label,
            "options": options
                .iter()
                .map(|o| serde_json::json!({"value": o.value, "label": o.label}))
                .collect::<Vec<_>>(),
            "default": default,
        }),
    }
}

/// 脱敏：按 schema 剥掉 `secret=true` 的 String 字段值（密钥不进 GET）。
fn redacted_config(
    config: &serde_json::Value,
    spec: Option<&ModSettingsSpec>,
) -> serde_json::Value {
    let mut obj = config.as_object().cloned().unwrap_or_default();
    if let Some(spec) = spec {
        for field in &spec.fields {
            if let ModSettingField::String {
                key, secret: true, ..
            } = field
            {
                obj.remove(key);
            }
        }
    }
    serde_json::Value::Object(obj)
}

#[cfg(test)]
#[path = "mods_routes_tests_support.rs"]
mod tests_support;

#[cfg(all(test, unix))]
#[path = "mods_routes_restore_tests.rs"]
mod restore_tests;

#[cfg(test)]
#[path = "mods_routes_tests.rs"]
mod tests;

#[cfg(test)]
mod backend_limit_tests {
    use super::*;

    #[test]
    fn mod_op_limiter_has_a_positive_cap() {
        assert_eq!(MOD_OP_LIMITER.limit(), MAX_CONCURRENT_MOD_OPS);
        assert!(MOD_OP_LIMITER.active() <= MAX_CONCURRENT_MOD_OPS);
    }
}
