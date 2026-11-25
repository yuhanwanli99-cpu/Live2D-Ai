//! 核心 emit 扇出点护栏（D3，2026-11-25）。
//!
//! # 它守什么
//!
//! `supervisor/spawn.rs` 里的 `emit` 包裹闭包是**核心数据流的唯一扇出点**：
//! 每个 `AppEvent` 都要经它决定「谁还能看见这条事实」。历史上它是两处：
//! 对外 `emit(ev.clone())` + Mod 事件桥 `project_conversation_to_mod`。
//!
//! companion 线曾在这里插入第三处——`crate::desk_pet::bridge::publish_from_app_event
//! (&ev)`——即**为一个 Mod 直接在核心链路里接线**。那是「Mod 需求改写核心」
//! 最硬的实证：它绕过了 `ModServices` 抽象、绕过了 registry，而且现有断言
//! 一条都拦不住。
//!
//! 本文件把扇出点**冻结为 2 处**，并禁止闭包里出现 `desk_pet::`。
//! 想加第三处 = 改本文件的 `EXPECTED_FANOUT`，那一行 diff 就是评审必看面。
//!
//! # 判据的口径（为什么读源码字符串）
//!
//! 扇出点是**语法结构**而非运行期可观测行为（闭包体里调几次函数，运行期
//! 只看得到副作用）。源码扫描是唯一能机械判定的办法，与
//! `web_api/tests_mod.rs::mod_sources_do_not_open_sockets` 同一取舍。
//! 剥注释是必须的——本文件的说明文字里就写着那些标识符。

/// 核心 emit 闭包允许的扇出点数（对外 emit + Mod 事件桥）。
///
/// **改这个常量必须同步在 PR 里说明**「新扇出点服务哪个 Mod、为什么不能走
/// `ModServices`」。历史上唯一一次破例（桌宠桥）已在 D3 撤除。
const EXPECTED_FANOUT: usize = 2;

/// 取出 `spawn.rs` 里 emit 包裹闭包的正文（剥注释后）。
fn emit_wrapper_body() -> String {
    let source = include_str!("spawn.rs");
    let lines: Vec<&str> = source
        .lines()
        // 剥行注释：说明性文字里会出现被禁止的标识符。
        .map(|l| match l.find("//") {
            Some(i) if !l[..i].contains('"') => &l[..i],
            _ => l,
        })
        .collect();
    let body = lines.join("\n");
    let start = body
        .find("Arc::new(move |ev: AppEvent| {")
        .expect("emit 包裹闭包锚点漂移：先改本判据再改代码（见 spawn.rs）");
    let rest = &body[start..];
    let end = rest.find("});").expect("emit 包裹闭包未闭合");
    rest[..end].to_string()
}

#[test]
fn emit_wrapper_fans_out_to_exactly_the_allowed_sinks() {
    let wrapper = emit_wrapper_body();
    // 扇出点 = 对外 emit + Mod 事件桥调用。
    let outward = wrapper.matches("emit(ev.clone())").count();
    let mod_bridge = wrapper.matches("f(topic").count();
    assert_eq!(
        outward, 1,
        "对外 emit 必须恰好 1 处（当前 {outward}）：多了说明有第二条外发通道"
    );
    assert_eq!(
        mod_bridge, 1,
        "Mod 事件桥必须恰好 1 处（当前 {mod_bridge}）"
    );
    assert_eq!(
        outward + mod_bridge,
        EXPECTED_FANOUT,
        "核心 emit 扇出点数变了：加扇出点必须改 EXPECTED_FANOUT 并在 PR 说明理由"
    );
}

/// **D3 的红线**：核心里不得出现任何 `desk_pet::` 直连。
///
/// 桌宠要对话事实，走 `ModServices.frontend_events`（通用前端能力）——
/// 它的订阅点在窗自己线程里，不在 supervisor 的 emit 闭包里。
#[test]
fn core_emit_closure_has_no_desk_pet_wiring() {
    let wrapper = emit_wrapper_body();
    assert!(
        !wrapper.contains("desk_pet"),
        "核心 emit 闭包里出现了 desk_pet 直连：桌宠必须走 ModServices.frontend_events，\
         不得让核心链路为一个 Mod 开专用口子（D3，2026-11-25）"
    );
}

/// 同一份纪律扩到 supervisor 全模块：核心数据流不得引用桌面窗实现。
#[test]
fn supervisor_modules_do_not_reference_desk_pet() {
    let mut offenders = Vec::new();
    for (name, src) in [
        ("spawn.rs", include_str!("spawn.rs")),
        ("run.rs", include_str!("run.rs")),
        ("mod_projection.rs", include_str!("mod_projection.rs")),
    ] {
        for (n, line) in src.lines().enumerate() {
            // 剥注释后再判（说明文字可以提到桌宠）。
            let code = match line.find("//") {
                Some(i) if !line[..i].contains('"') => &line[..i],
                _ => line,
            };
            if code.contains("desk_pet") {
                offenders.push(format!("{name}:{}", n + 1));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "supervisor 核心数据流出现 desk_pet 引用：{offenders:?}。\
         桌宠是 Mod，不得被核心链路直接依赖（D3）"
    );
}
