// cli 解析测试。
//
// 2026-10-01（W2-B / D1 第二段）：原生壳 CLI（`--window-smoke` / `--model-smoke` /
// `--smoke-frames` / `--smoke-timeout-secs` / `--pet-mode` / `--chat` / `--config` /
// `--benchmark*`）随壳删除，对应 8 条测试**随资产冻结退出**（逐条名字见
// `docs/architecture/ARCHIVED-native-shell.md`）；本文件同时**新增**一条
// 「被移除的入口必须报错」的机械钉子，防止它们悄悄回来。

use std::time::Duration;

use super::{Command, parse_args, parse_args_for};

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(ToString::to_string).collect()
}

#[test]
fn no_args_follow_platform_default() {
    let expected = if cfg!(windows) {
        Command::Web {
            port: super::DEFAULT_HTTP_PORT,
            dev_mode: false,
        }
    } else {
        Command::Info
    };
    assert_eq!(parse_args(&args(&[])), Ok(expected));
}

#[test]
fn help_and_errors() {
    assert!(parse_args(&args(&["--help"])).is_err());
    assert!(parse_args(&args(&["-h"])).is_err());
    assert!(parse_args(&args(&["--bogus"])).is_err());
    // 被移除的入口一律「未知参数」（防回归：不要把它们悄悄加回来）。
    for removed in [
        "--window-smoke",
        "--model-smoke",
        "--smoke-frames",
        "--smoke-timeout-secs",
        "--pet-mode",
        "--chat",
        "--config",
        "--benchmark",
        "--benchmark-mode",
        "--benchmark-warmup",
        "--benchmark-frames",
        "--benchmark-output",
        "--benchmark-headless",
    ] {
        assert!(
            parse_args(&args(&[removed])).is_err(),
            "{removed} 已随原生壳移出，必须报未知参数"
        );
    }
}

/// 被移除入口的防回归钉子（W2-B 新增）：逐个点名 + 断言错误信息是「未知参数」。
#[test]
fn removed_native_shell_flags_are_unknown_parameters_not_silently_ignored() {
    for removed in ["--window-smoke", "--model-smoke", "--chat", "--pet-mode"] {
        let err = parse_args(&args(&[removed])).expect_err("必须报错");
        assert!(
            err.message.contains("未知参数"),
            "{removed} 的错误应指明未知参数，实际: {}",
            err.message
        );
    }
}

#[test]
fn audio_smoke_defaults_to_short_quiet_tone() {
    assert_eq!(
        parse_args(&args(&["--audio-smoke"])),
        Ok(Command::AudioSmoke {
            duration: Duration::from_secs_f64(super::DEFAULT_AUDIO_SMOKE_SECS),
            silence: false,
        })
    );
    // 静音开关只改内容，不改时长。
    assert_eq!(
        parse_args(&args(&["--audio-smoke", "--audio-smoke-silence"])),
        Ok(Command::AudioSmoke {
            duration: Duration::from_secs_f64(super::DEFAULT_AUDIO_SMOKE_SECS),
            silence: true,
        })
    );
}

#[test]
fn audio_smoke_flags_imply_audio_mode_and_are_order_free() {
    let expected = Ok(Command::AudioSmoke {
        duration: Duration::from_millis(1500),
        silence: true,
    });
    assert_eq!(
        parse_args(&args(&[
            "--audio-smoke-secs",
            "1.5",
            "--audio-smoke",
            "--audio-smoke-silence"
        ])),
        expected
    );
    assert_eq!(
        parse_args(&args(&[
            "--audio-smoke-silence",
            "--audio-smoke-secs",
            "1.5"
        ])),
        parse_args(&args(&[
            "--audio-smoke-secs",
            "1.5",
            "--audio-smoke-silence"
        ])),
    );
    // 时长/静音可以脱离显式 --audio-smoke 单独出现（已隐含模式）。
    assert_eq!(
        parse_args(&args(&["--audio-smoke-secs", "2"])),
        Ok(Command::AudioSmoke {
            duration: Duration::from_secs(2),
            silence: false,
        })
    );
}

#[test]
fn audio_smoke_rejects_bad_durations() {
    for bad in [
        vec!["--audio-smoke-secs"],
        vec!["--audio-smoke-secs", ""],
        vec!["--audio-smoke-secs", "0"],
        vec!["--audio-smoke-secs", "-1"],
        vec!["--audio-smoke-secs", "abc"],
        vec!["--audio-smoke-secs", "NaN"],
        vec!["--audio-smoke-secs", "inf"],
        vec!["--audio-smoke-secs", "31"],
    ] {
        assert!(parse_args(&args(&bad)).is_err(), "{bad:?} 应被拒绝");
    }
    // 边界值合法：30 秒整。
    assert!(parse_args(&args(&["--audio-smoke-secs", "30"])).is_ok());
}

#[test]
fn web_alone_implies_web_mode_with_default_port() {
    assert_eq!(
        parse_args(&args(&["--web"])),
        Ok(Command::Web {
            port: super::DEFAULT_HTTP_PORT,
            dev_mode: false,
        })
    );
}

#[test]
fn http_port_implies_web_and_overrides_default() {
    assert_eq!(
        parse_args(&args(&["--http-port", "19999"])),
        Ok(Command::Web {
            port: 19999,
            dev_mode: false
        })
    );
}

#[test]
fn web_is_mutually_exclusive_with_the_only_remaining_mode() {
    // W2-B 后唯一与 --web 并列的模式是音频冒烟；其余「互斥」由 help_and_errors
    // 的「已移除入口」断言覆盖（它们现在是未知参数）。
    assert!(parse_args(&args(&["--web", "--audio-smoke"])).is_err());
    assert!(parse_args(&args(&["--audio-smoke", "--http-port", "19000"])).is_err());
}

#[test]
fn http_port_bounds_are_enforced() {
    // 0 不合法（u16 解析失败）
    assert!(parse_args(&args(&["--http-port", "0"])).is_err());
    // 字符串非法
    assert!(parse_args(&args(&["--http-port", "abc"])).is_err());
    // < 1024 拒绝
    assert!(parse_args(&args(&["--http-port", "80"])).is_err());
    // 1024 通过
    assert_eq!(
        parse_args(&args(&["--http-port", "1024"])),
        Ok(Command::Web {
            port: 1024,
            dev_mode: false
        })
    );
    // 65535 通过
    assert_eq!(
        parse_args(&args(&["--http-port", "65535"])),
        Ok(Command::Web {
            port: 65535,
            dev_mode: false
        })
    );
    // 65536 失败（超 u16）
    assert!(parse_args(&args(&["--http-port", "65536"])).is_err());
}

// ===== W7 任务：--dev-mode CLI 覆盖 =====

#[test]
fn dev_mode_flag_alone_uses_platform_default() {
    let expected = if cfg!(windows) {
        Command::Web {
            port: super::DEFAULT_HTTP_PORT,
            dev_mode: true,
        }
    } else {
        Command::Info
    };
    assert_eq!(parse_args(&args(&["--dev-mode"])), Ok(expected));
}

#[test]
fn web_alone_with_dev_mode_sets_dev_mode_true() {
    // --web + --dev-mode → dev_mode: true（CLI 覆盖，优先级最高）。
    assert_eq!(
        parse_args(&args(&["--web", "--dev-mode"])),
        Ok(Command::Web {
            port: super::DEFAULT_HTTP_PORT,
            dev_mode: true,
        })
    );
}

#[test]
fn http_port_with_dev_mode_sets_both() {
    // --http-port + --dev-mode → 端口生效 + dev_mode: true。
    assert_eq!(
        parse_args(&args(&["--http-port", "19999", "--dev-mode"])),
        Ok(Command::Web {
            port: 19999,
            dev_mode: true,
        })
    );
    // 顺序无关：--dev-mode 在前也工作。
    assert_eq!(
        parse_args(&args(&["--dev-mode", "--http-port", "19999"])),
        Ok(Command::Web {
            port: 19999,
            dev_mode: true,
        })
    );
}

#[test]
fn dev_mode_can_be_repeated_and_stays_true() {
    // --dev-mode 重复出现仍是 true（idempotent；无错误）。
    assert_eq!(
        parse_args(&args(&["--web", "--dev-mode", "--dev-mode"])),
        Ok(Command::Web {
            port: super::DEFAULT_HTTP_PORT,
            dev_mode: true,
        })
    );
}

#[test]
fn flags_are_order_independent_and_combinable() {
    // 幸存的组合：--audio-smoke-secs + --audio-smoke-silence 与顺序无关。
    let a = parse_args(&args(&[
        "--audio-smoke-silence",
        "--audio-smoke-secs",
        "3",
        "--audio-smoke",
    ]));
    let b = parse_args(&args(&[
        "--audio-smoke",
        "--audio-smoke-secs",
        "3",
        "--audio-smoke-silence",
    ]));
    assert_eq!(a, b);
    assert_eq!(
        a,
        Ok(Command::AudioSmoke {
            duration: Duration::from_secs(3),
            silence: true,
        })
    );
    // --web 与 --http-port/--dev-mode 组合亦与顺序无关。
    assert_eq!(
        parse_args(&args(&["--web", "--http-port", "18081", "--dev-mode"])),
        parse_args(&args(&["--dev-mode", "--http-port", "18081", "--web"])),
    );
}

// ===== 0.4.0 rc.1：Windows 包「双击即用」的缺省命令 =====

/// 纯函数（按 `std::env::consts::OS` 的字符串）钉住两侧语义：
/// Windows → Web 18080（无窗，不因此打开浏览器）；其它目标 → Info。
#[test]
fn default_command_is_web_only_for_windows() {
    assert_eq!(
        super::default_command("windows", false),
        Command::Web {
            port: super::DEFAULT_HTTP_PORT,
            dev_mode: false,
        }
    );
    assert_eq!(
        super::default_command("windows", true),
        Command::Web {
            port: super::DEFAULT_HTTP_PORT,
            dev_mode: true,
        }
    );
    assert_eq!(super::default_command("linux", false), Command::Info);
    assert_eq!(super::default_command("macos", true), Command::Info);
    assert_eq!(
        super::DEFAULT_HTTP_PORT,
        18080,
        "包里写死的是 127.0.0.1:18080"
    );
    // 不读本机 OS：Windows 无参是 Web，其它目标无参是 Info。
    assert_eq!(parse_args_for("linux", &args(&[])), Ok(Command::Info));
    assert_eq!(parse_args_for("macos", &args(&[])), Ok(Command::Info));
    assert_eq!(
        parse_args_for("windows", &args(&[])),
        Ok(Command::Web {
            port: super::DEFAULT_HTTP_PORT,
            dev_mode: false,
        })
    );
}

// ===== S6（2026-11-25）：`--desk-pet` 已删除 =====
//
// 迁移前这里有 7 条测试，全部围绕 `Command::DeskPet` 变体与 `desk_pet_supported`
// 纯函数。D1 迁移把窗搬进 Mod 后，`--desk-pet` **不再是产品能力**（它是「窗还
// 住在宿主里」那段过渡期的未规范化入口），那 7 条测试的断言对象一起消失了。
//
// 但「删掉一个开关」本身需要被钉住：否则日后有人图省事把它加回来，会同时
// 复活「宿主为单个 Mod 开专用启动参数」这条耦合。

/// `--desk-pet` 现在必须是**未知参数**（而不是悄悄接受、什么都不做）。
///
/// 逐字断言这条比「测试不存在」有价值：它明确表达了「这个开关已被有意移除」。
#[test]
fn desk_pet_flag_is_now_an_unknown_argument() {
    for os in ["windows", "linux", "macos"] {
        let err = parse_args_for(os, &args(&["--desk-pet"]))
            .expect_err("--desk-pet 已删除，任何目标都必须报未知参数");
        assert!(
            err.message.contains("未知参数"),
            "{os} 应报未知参数，实际: {}",
            err.message
        );
        assert!(
            err.message.contains("--desk-pet"),
            "错误消息应点名该参数，实际: {}",
            err.message
        );
    }
}

/// 缺省命令不受影响：Windows 无参仍是 `--web` 18080。
///
/// 双击入口已经换成 Flutter 启动器。宿主这条命令只听端口，不开浏览器。
#[test]
fn default_command_on_windows_stays_web_not_desk_pet() {
    assert_eq!(
        super::default_command("windows", false),
        Command::Web {
            port: 18080,
            dev_mode: false,
        }
    );
    assert_eq!(
        parse_args_for("windows", &args(&[])),
        Ok(Command::Web {
            port: 18080,
            dev_mode: false,
        })
    );
    assert!(
        !crate::host_layout::opens_browser_on_listen(),
        "Windows 无参等价于 --web，但监听成功不再打开浏览器"
    );
}

/// USAGE 不得再**推销** `--desk-pet`——但要能说明它已删除。
///
/// 判据不是「正文不含这七个字符」。说明「已经删了、改走启动器页」本身
/// 有价值（用户按旧文档敲过这条命令，需要知道为什么现在不灵了）。所以
/// 判据是：它**不出现在「选项:」那一节**，也就是不再被列为可用开关。
#[test]
fn usage_no_longer_advertises_desk_pet_as_an_option() {
    let usage = super::USAGE;
    let Some(options_start) = usage.find("选项:") else {
        panic!("USAGE 必须有「选项:」小节");
    };
    let Some(notes_start) = usage.find("说明:") else {
        panic!("USAGE 必须有「说明:」小节");
    };
    assert!(
        options_start < notes_start,
        "USAGE 小节顺序：选项 在 说明 之前"
    );
    let options = &usage[options_start..notes_start];
    assert!(
        !options.contains("--desk-pet"),
        "「选项:」小节不得再把 --desk-pet 列为可用开关（删了却还列着比不删更糟）"
    );
    // 说明里允许（且应该）保留「已删除」这一句，让按旧文档来的人有答案。
    let notes = &usage[notes_start..];
    assert!(
        notes.contains("--desk-pet") && notes.contains("删除"),
        "「说明:」小节应告诉用户 --desk-pet 已删除、改走启动器页"
    );
}
