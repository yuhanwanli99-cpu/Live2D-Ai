#!/usr/bin/env python3
"""0.4.6 带 Mod 的 Windows 包实现体（由 scripts/pack-windows.sh 调用，不单独对外）。

职责（与 docs/versions/0.4.md §0.4.6 一致）：
  1. 用 mktemp 临时根 + 「git worktree add --detach <BASE_SHA>」起一次性干净树；
  2. 六个兄弟仓库按 PINNED 里的**固定完整提交**导出（`git archive <full sha>`；
     绝不 HEAD、绝不 clone、绝不回退到当前 checkout；任一仓库/提交缺失即硬失败）。
     目录名必须是 Live2D-Ai / live2d-ai-mod-*，让它们 Cargo.toml 的
     ../Live2D-Ai/... path 依赖自洽；dirty src/child.rs 不会进包；
  3. 在临时树里按 docs/architecture/two-repo-mods.md 第 4 节挂载：根
     [workspace.dependencies] path、desktop 六个 **optional** 依赖、把已提交的
     空特征 `packed-mods = []` 改写成 `["dep:..."]` 清单、main.rs 工厂表+工厂数
     断言、缺省 manifest 只启用 external-input。宿主路由已由分支提交的
     web_api/mod_front_routes.rs 承担——**不再**恢复任何旧文件、不生成
     external_coalesce.rs、不再改 web_api/mod.rs 的合并器/A2A 分支；
  4. 验证：Linux cargo check、windows-msvc check（缺 MSVC 原生工具链，记录原文）、
     windows-gnu check（本机唯一可走通）、gnu release 编 exe——全部带
     `--features packed-mods`；
  5. trunk 构建 /render wasm、flutter build web、组装 dist/（包根含出厂
     mods.json + README.txt；0.6.0 起额外带 tools/cosyvoice3/ sidecar 安装脚本）、
     可选 zip（当前 = live2d-ai-windows-0.7.0-rc.1.zip + .sha256）；
  6. 临时树一律删除（含失败路径），并验证 git worktree list 恢复原状。

红线：不改主仓、不提交、不 push；不克隆兄弟仓库、不下载权重；不拷维护者的
live2d-ai.toml / .env / mods.json；不点火、不占 18080；没有 Windows 实机就写未验。
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import zipfile
from pathlib import Path

MOD_NAMES = [
    "external-input",
    "local-tts",
    "local-engine",
    "a2a",
    # 0.6.0：Windows 专属（Windows 原生 CosyVoice3 sidecar 守护），
    # 不依赖 WSL2；权重 / 参考音色不进包（用户自备，见 tools/cosyvoice3/README.md）。
    "cosyvoice3-tts",
    # 2026-11-16（rc.4）：第 6 个 Mod，id `desk-pet`。
    # **2026-11-25（S7，D1 迁移收口）**：整扇 Win32 透传窗已搬进本 Mod 仓库，
    # 宿主 `desk_pet/` 与 `--desk-pet` 命令行一并删除。开窗入口只剩
    # 「启用 desk-pet」——启动器页点进去，或（OBS 场景）用本包附带的
    # `start-desk-pet-obs.cmd`。出厂仍**停用**（迁移不改变出厂态）。
    "desk-pet",
]
ORDER = MOD_NAMES

# name -> (workspace dep key, crate ident, factory const)
INFO = {
    "external-input": ("live2d-ai-mod-external-input", "live2d_ai_mod_external_input", "FACTORY"),
    "local-tts": ("live2d-ai-mod-local-tts", "live2d_ai_mod_local_tts", "MELO_FACTORY"),
    "local-engine": ("live2d-ai-mod-local-engine", "live2d_ai_mod_local_engine", "FACTORY"),
    "a2a": ("live2d-ai-mod-a2a", "live2d_ai_mod_a2a", "FACTORY"),
    "cosyvoice3-tts": ("live2d-ai-mod-cosyvoice3", "live2d_ai_mod_cosyvoice3", "COSYVOICE3_FACTORY"),
    "desk-pet": ("live2d-ai-mod-desk-pet", "live2d_ai_mod_desk_pet", "FACTORY"),
}

# 六个兄弟仓库的**固定完整提交**（40 位 sha）。导出只认这些值——
# 不接受 HEAD / 分支名 / 短 sha，也不回退到当前 checkout；仓库或提交缺失 =
# 硬失败（见 export_repo_commit）。改这里 = 明确换一次导出基线。
PINNED = {
    "external-input": "66f82868e01165cecb7faffd6f1a6233c5a6804f",
    "local-tts": "440f7ea51253754491f0c08ad0eeb28214f30351",
    "local-engine": "32bbe9ff56b247fb36b6ec91f188386a00137946",
    "a2a": "e878b3905d82c8eb1f5af5780588714f31bbc0f1",
    # 0.6.0：crate + sidecar/ 安装脚本（Windows 原生启动器，不含权重）
    "cosyvoice3-tts": "1a05bf47e880ceebbf5899c0394b0827a0ce2cd6",
    # 2026-11-25（S7，D1 迁移收口）：desk-pet 从「配置面 Mod」变成「整扇窗的
    # Mod」——Win32 绑定、OffscreenRenderer、气泡、会话框、按住说话全部搬进
    # 该仓库。这个 SHA 的 crate 依赖 `l2d` + `cpal`（Cargo.lock 14 → 327 包），
    # 导出的包体因此明显变大；出厂 `enabled:false` 不变。
    # 迁移前钉的是 rc.1 的 e52549b9…（只持配置与可观测状态）。
    "desk-pet": "46c8c4b8c011d7a20f534d9578da34d29221086a",
}

# 包根 mods.json（出厂态，2 空格缩进）：只有 external-input 启用；
# 两个 spawn-only Mod 固定 on_apply + 空 program（Windows 侧没有随包入口）。
PACKAGE_MODS_JSON = """{
  "mods": {
    "external-input": { "enabled": true, "config": {} },
    "local-tts-melo": { "enabled": false, "config": { "launch_mode": "on_apply", "program": "" } },
    "local-engine": { "enabled": false, "config": { "launch_mode": "on_apply", "program": "" } },
    "a2a": { "enabled": false, "config": {} },
    "cosyvoice3-tts": { "enabled": false, "config": {} },
    "desk-pet": { "enabled": false, "config": {} }
  }
}
"""

# 包根 README.txt（UTF-8，多行，行尾 \n；不再多空行）。
PACKAGE_README = """进入本目录后双击 live2d-ai-desktop.exe。它听 127.0.0.1:18080。
不要用 WSL 里的 mods.json、.env、live2d-ai.toml 覆盖本目录。
出厂只启用 external-input。local-tts-melo 没有 Windows 可执行文件，保持关闭。
六个 Mod 已经编进 exe，不是旁边的 dll；desk-pet 是较大的独立可选 Mod，不是核心。
desk-pet 出厂停用；要开桌宠窗，在启动器页启用它，或双击本目录的
start-desk-pet-obs.cmd（它会先起宿主再启用 desk-pet，并按绿幕配置）。
桌宠直播专项不阻塞核心 RC。
cosyvoice3-tts 是 Windows 专属（不依赖 WSL2），出厂停用；用户自备 CosyVoice3 权重与
参考音色后，按 tools/cosyvoice3/README.md 装 sidecar，再在设置里启用。权重/参考音色不进本包。
本包 [tts] 已指向 127.0.0.1:8011：先跑 tools/cosyvoice3/setup.ps1，再跑
tools/cosyvoice3/start.cmd 起 sidecar；sidecar 没起时测试 TTS 会报 network_failed。
实验功能：双击 start-desk-pet-obs.cmd 后，用 OBS Window Capture + Chroma Key #00FF00。
启动器设 green：桌面显示绿底并强制 opacity=1；不设变量默认透明。
原生 RMS 口型要求 server/cpal 成功。
本包包含 Bai 渲染必需文件。作者条款未明确授权公开再分发；维护者 2026-11-20 决定
本轮继续分发，这不表示已获授权或法律合规结论；作者提出后即移除。
DeepSeek-chan 公皮只放作者原始发布页（UP主：神宫凉子）：
【免费live2D模型】大肥鱼人手一只的时代到了！？｜Deepseek小鲸鱼｜连带psd一起分享！
https://www.bilibili.com/video/BV1KmxY66EZ3/
署名：原画及拆分 神宫凉子；Live2D 建模 霓虹猫_NeonNeko；模型来源 神宫凉子免费配布模型。
DeepSeek-chan 模型与 PSD 不随主仓、不随包分发（含本 Windows zip）；未经作者明确授权不得再分发。
用户原 zip 保持不动，本包不读取、不复制、不重打包其中内容。
"""

# OBS 桌宠启动器（UTF-8 / CRLF）。
#
# **S7（2026-11-25）重写**：原脚本跑 `live2d-ai-desktop.exe --desk-pet`——那条
# 命令行在 S6 已删除，照原样发出去就是「双击 → 未知参数 → 立刻退出」。窗现在
# 由 Mod 自己开，所以脚本改成两步：**先起宿主，再让宿主启用 desk-pet**。
#
# 为什么走 HTTP 而不是直接改 mods.json：
#   1. 改文件等于绕开宿主的唯一写者（`ModRegistry.persist_manifest`），与他并发的
#      读改写会互相回滚、丢未知键；
#   2. `POST /api/v1/mods/desk-pet/enable`（无正文、带 loopback Origin）本来就是
#      「启用一个 Mod」的正规入口，与启动器页点「进入」走同一条路；旧的
#      `POST /api/v1/mods/desk-pet`（正文 action=enable）在 S6 已冻结，回 501。
#   3. 不需要 PowerShell / jq / python——包里不假设用户装了任何东西。
#
# 用 `curl.exe`：Windows 10 1803+ 自带。等待最多 30 秒（1 秒一次），覆盖宿主
# bind 到能应答的那几百毫秒。
DESK_PET_OBS_LAUNCHER = (
    "@echo off\r\n"
    "setlocal\r\n"
    "cd /d \"%~dp0\"\r\n"
    "set \"LIVE2D_AI_WEB_AUDIO=server\"\r\n"
    "set \"LIVE2D_AI_DESK_PET_CHROMA=green\"\r\n"
    "set \"LIVE2D_AI_WS_AUDIO=\"\r\n"
    "set \"LIVE2D_AI_NO_BROWSER=1\"\r\n"
    "set \"TRIES=0\"\r\n"
    "start \"live2d-ai\" /b \"%~dp0live2d-ai-desktop.exe\" --http-port 18080\r\n"
    ":wait_host\r\n"
    "curl.exe -s -o nul -f http://127.0.0.1:18080/api/v1/app/status\r\n"
    "if not errorlevel 1 goto enable_pet\r\n"
    "set /a TRIES+=1\r\n"
    "if %TRIES% GEQ 30 goto host_timeout\r\n"
    "timeout /t 1 /nobreak >nul\r\n"
    "goto wait_host\r\n"
    ":enable_pet\r\n"
    "curl.exe -s -f -X POST \"http://127.0.0.1:18080/api/v1/mods/desk-pet/enable\" -H \"Origin: http://127.0.0.1:18080\"\r\n"
    "if errorlevel 1 goto enable_failed\r\n"
    "echo desk-pet 已启用（OBS 绿幕）。窗口应在几秒内出现。\r\n"
    "echo 用 OBS Window Capture 捕获它，Chroma Key 填 #00FF00。\r\n"
    "echo.\r\n"
    "echo 关掉桌宠：在网页端设置里停用 desk-pet，或在任务管理器结束 live2d-ai-desktop.exe。\r\n"
    "echo 本窗口可以关掉，宿主会继续在后台运行。\r\n"
    "pause\r\n"
    "exit /b 0\r\n"
    ":enable_failed\r\n"
    "echo [错误] 宿主已启动，但启用 desk-pet 失败。\r\n"
    "echo        请打开 http://127.0.0.1:18080/ ，在启动器页启用桌宠。\r\n"
    "pause\r\n"
    "exit /b 1\r\n"
    ":host_timeout\r\n"
    "echo [错误] 等了 30 秒宿主仍未应答 http://127.0.0.1:18080 。\r\n"
    "echo        常见原因：端口被占用、或上一次的进程还没退出。\r\n"
    "pause\r\n"
    "exit /b 1\r\n"
)

PACKAGE_VERSION = "0.7.0-rc.1"
PACKAGE_ZIP_NAME = "live2d-ai-windows-" + PACKAGE_VERSION + ".zip"
ZIP_REQUIRED_PATHS = (
    "README.txt", "start-desk-pet-obs.cmd", "RELEASE_NOTES.md", "pack-manifest.json", "mods.json", "live2d-ai.toml",
    "live2d-ai-desktop.exe", "web/index.html", "web/render/index.html", "assets/actions/presets.json",
    "assets/models/bai/MODEL_LICENSE.md", "assets/models/bai/runtime/bai.model3.json", "assets/models/bai/runtime/bai.moc3",
    "assets/models/bai/runtime/bai.cdi3.json", "assets/models/bai/runtime/bai.physics3.json", "assets/models/bai/runtime/bai.16384/texture_00_4096.png", "tools/cosyvoice3/README.md",
)

# 这两个资产目录只发布明确列出的文件；HEAD 的 .gitkeep 只是仓库占位，不进包。
# 其它模型、PSD、原始 zip 或重命名文件无论叫什么，都不在发布白名单内。
ASSET_PUBLISH_ROOTS = ("assets/models/", "assets/actions/")
ASSET_PUBLISH_ALLOWLIST = frozenset({
    "assets/models/README.md",
    "assets/models/bai/MODEL_LICENSE.md",
    "assets/models/bai/runtime/bai.model3.json",
    "assets/models/bai/runtime/bai.moc3",
    "assets/models/bai/runtime/bai.cdi3.json",
    "assets/models/bai/runtime/bai.physics3.json",
    "assets/models/bai/runtime/bai.16384/texture_00_4096.png",
    "assets/actions/presets.json",
    "assets/actions/preset_labels.json",
})

PROXY_KEYS = ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"]

MSVC_TARGET = "x86_64-pc-windows-msvc"
GNU_TARGET = "x86_64-pc-windows-gnu"


def log(msg: str) -> None:
    print("==> " + msg, flush=True)


def note(msg: str) -> None:
    print("    " + msg, flush=True)


def warn(msg: str) -> None:
    print("[warn] " + msg, file=sys.stderr, flush=True)


def eprint(msg: str) -> None:
    print(msg, file=sys.stderr, flush=True)


def die(msg: str) -> None:
    raise SystemExit("[error] " + msg)


def clean_env() -> dict:
    """清代理 / NO_COLOR（0.4 既有纪律：跑 cargo/flutter 前清掉）。"""
    env = os.environ.copy()
    for key in PROXY_KEYS + ["NO_COLOR"]:
        env.pop(key, None)
    return env


def run_logged(label: str, cmd: list, log_path: Path, cwd=None,
               env=None, fatal: bool = True) -> bool:
    log("运行：" + label)
    log_path.parent.mkdir(parents=True, exist_ok=True)
    with open(log_path, "wb") as fh:
        rc = subprocess.run(cmd, cwd=None if cwd is None else str(cwd), env=env,
                            stdout=fh, stderr=subprocess.STDOUT).returncode
    if rc == 0:
        note("[ok] " + label + "（日志 " + str(log_path) + "）")
        return True
    warn("[fail] " + label + "（exit " + str(rc) + "，日志 " + str(log_path) + "）")
    try:
        tail = log_path.read_text(encoding="utf-8", errors="replace").splitlines()[-30:]
        eprint("\n".join(tail))
    except OSError:
        pass
    if fatal:
        die(label + " 失败（原文见 " + str(log_path) + "）")
    return False


def git(repo: Path, *args: str, check: bool = True) -> subprocess.CompletedProcess:
    proc = subprocess.run(["git", "-C", str(repo), *args],
                          capture_output=True, text=True)
    if check and proc.returncode != 0:
        die("git " + " ".join(args) + " 失败：" + (proc.stderr.strip() or proc.stdout.strip()))
    return proc


def target_installed(triple: str) -> bool:
    rustup = shutil.which("rustup")
    if rustup:
        proc = subprocess.run([rustup, "target", "list", "--installed"],
                              capture_output=True, text=True)
        if proc.returncode == 0:
            return triple in proc.stdout.split()
    proc = subprocess.run(["rustc", "--print", "target-libdir", "--target", triple],
                          capture_output=True, text=True)
    return proc.returncode == 0 and bool(proc.stdout.strip())


def export_repo_commit(src: Path, sha: str, dest: Path) -> None:
    """git archive <固定完整提交> | tar -x：只导出该提交内容（无 .git/target/权重）。

    硬失败：仓库不存在、提交不存在、不是 40 位完整 sha、或 archive 失败都直接
    die；**没有** HEAD 回退，也**没有**从当前 checkout 拷贝的兜底路径。
    """
    if not re.fullmatch(r"[0-9a-f]{40}", sha):
        die("固定提交不是 40 位小写 sha：" + str(sha))
    if not src.is_dir():
        die("兄弟仓库不存在：" + str(src) + "（不回退到任何其他 checkout）")
    if git(src, "cat-file", "-e", sha + "^{commit}", check=False).returncode != 0:
        die("兄弟仓库 " + str(src) + " 里没有固定提交 " + sha
            + "（不回退 HEAD、不 clone）")
    dest.mkdir(parents=True, exist_ok=True)
    p1 = subprocess.Popen(["git", "-C", str(src), "archive", sha],
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    p2 = subprocess.Popen(["tar", "-x", "-C", str(dest)], stdin=p1.stdout)
    assert p1.stdout is not None
    p1.stdout.close()
    rc2 = p2.wait()
    rc1 = p1.wait()
    if rc1 != 0 or rc2 != 0:
        err = p1.stderr.read().decode("utf-8", "replace") if p1.stderr else ""
        die("导出兄弟仓库失败：" + str(src) + "（" + sha + "，git archive rc="
            + str(rc1) + "，tar rc=" + str(rc2) + "）" + err)


def read_text(path: Path) -> str:
    return path.read_text(encoding="utf-8")


def write_text(path: Path, text: str) -> None:
    path.write_text(text, encoding="utf-8")


def replace_once(text: str, old: str, new: str, what: str) -> str:
    n = text.count(old)
    if n != 1:
        die("glue 锚点不匹配（" + what + "）：期望 1 处，实际 " + str(n)
            + " 处。基线可能改动了这段代码，请最小适配 scripts/pack_windows_glue.py。")
    return text.replace(old, new, 1)


def patch_tree(wtree: Path, mods: list) -> int:
    """挂载：可选依赖 / packed-mods 特征 / 工厂表 / 缺省 manifest。返回工厂数。"""
    mods = [m for m in ORDER if m in mods]

    # --- 五步链 1：根 [workspace.dependencies]
    root_toml = read_text(wtree / "Cargo.toml")
    anchor = "[workspace.dependencies]\n"
    deps = "".join(
        INFO[m][0] + ' = { path = "../' + INFO[m][0] + '" }\n' for m in mods
    )
    root_toml = replace_once(
        root_toml,
        anchor,
        anchor
        + "# pack-windows.sh 临时树（不提交）：兄弟仓库 git archive 导出后的 path 依赖。\n"
        + deps,
        "根 Cargo.toml [workspace.dependencies]",
    )
    write_text(wtree / "Cargo.toml", root_toml)

    # --- 五步链 2a：desktop Cargo.toml 六个依赖必须是 optional（由特征开关）
    desk = read_text(wtree / "crates/live2d-ai-desktop/Cargo.toml")
    anchor = 'live2d-ai-mod-system = { path = "../live2d-ai-mod-system" }\n'
    deps = "".join(
        INFO[m][0] + " = { workspace = true, optional = true }\n" for m in mods
    )
    desk = replace_once(
        desk,
        anchor,
        anchor
        + "# pack-windows.sh 临时树（不提交）：六个 Mod 实现编进本二进制，"
          "由 packed-mods 特征统一启用（工厂数同步）。\n"
        + deps,
        "desktop Cargo.toml [dependencies]",
    )

    # --- 五步链 2b：把已提交的空特征填成 dep: 清单（锚点 = 单独一行）
    # 分支提交的 [features] 段里有一行 `packed-mods = []`；这里只改这一行，
    # 特征名保持 `packed-mods`，所有 cargo check/build 都带 --features packed-mods。
    feature_anchor = "packed-mods = []\n"
    features = ", ".join('"dep:' + INFO[m][0] + '"' for m in mods)
    desk = replace_once(
        desk,
        feature_anchor,
        "packed-mods = [" + features + "]\n",
        "desktop Cargo.toml [features] packed-mods",
    )
    write_text(wtree / "crates/live2d-ai-desktop/Cargo.toml", desk)

    # --- 五步链 3：main.rs 工厂表 + 工厂数断言
    main_rs_path = wtree / "crates/live2d-ai-desktop/src/main.rs"
    main_rs = read_text(main_rs_path)
    empty = ("pub static AVAILABLE_MOD_FACTORIES: "
             "&[&dyn live2d_ai_mod_system::ModFactory] = &[];")
    factories = "".join("    &" + INFO[m][1] + "::" + INFO[m][2] + ",\n" for m in mods)
    main_rs = replace_once(
        main_rs,
        empty,
        "pub static AVAILABLE_MOD_FACTORIES: "
        "&[&dyn live2d_ai_mod_system::ModFactory] = &[\n"
        "    // pack-windows.sh 临时树（不提交）：兄弟仓库导出的 Mod 工厂。\n"
        + factories
        + "];",
        "main.rs AVAILABLE_MOD_FACTORIES",
    )
    count = len(mods)
    test_re = re.compile(r"#\[test\]\n    fn mod_count_is_zero\(\) \{.*?\n    \}\n", re.S)
    match = test_re.search(main_rs)
    if not match:
        die("glue 锚点不匹配（main.rs mod_count_is_zero）：基线改动了工厂数断言，"
            "请最小适配 scripts/pack_windows_glue.py。")
    new_test = (
        "    /// pack-windows.sh 临时树（不提交）：工厂数 = 链入的兄弟仓库数（%d）。\n"
        "    #[test]\n"
        "    fn chained_mod_count_is_expected() {\n"
        "        assert_eq!(\n"
        "            super::AVAILABLE_MOD_FACTORIES.len(),\n"
        "            %d,\n"
        '            "pack-windows.sh 临时树：工厂数必须等于链入的 Mod 仓库数"\n'
        "        );\n"
        "    }\n"
    ) % (count, count)
    main_rs = main_rs[: match.start()] + new_test + main_rs[match.end():]
    write_text(main_rs_path, main_rs)

    # --- 缺省 manifest 只启用 external-input
    # 宿主路由已由分支提交的 web_api/mod_front_routes.rs 承担，本脚本不再改
    # web_api/mod.rs；这里只写 manifest，且 local-tts-melo **不进启用表**
    # （出厂不拉起）。六个库仍链进临时树
    # （Cargo 依赖 / 工厂表不动），只是出厂不再启用一个在 Windows 上必然失败
    # 的 Mod——0.4.1 的包里它的缺省入口是打包机的
    # /tmp/live2d-ai-pack.<随机>/…/melo/start.sh。用户以后把 program 配成
    # .exe 再自己启用。
    cli_path = wtree / "crates/live2d-ai-desktop/src/web_api/cli_entry.rs"
    cli = read_text(cli_path)
    enabled = []
    if "external-input" in mods:
        enabled.append('            "external-input": { "enabled": true, "config": {} }')
    if enabled:
        manifest = (
            "// pack-windows.sh 临时树（不提交）：出厂只启用 external-input"
            "（local-tts-melo 出厂停用）。\n"
            "    serde_json::json!({\n"
            '        "mods": {\n'
            + ",\n".join(enabled)
            + "\n        }\n"
            "    })"
        )
    else:
        manifest = '    serde_json::json!({ "mods": {} })'
    cli = replace_once(
        cli,
        'serde_json::json!({ "mods": {} })',
        manifest,
        "cli_entry.rs default_mods_manifest",
    )
    test_re = re.compile(
        r"#\[test\]\n    fn default_mods_manifest_has_no_mods\(\) \{.*?\n    \}\n", re.S
    )
    match = test_re.search(cli)
    if match:
        ids = ", ".join(
            '"' + i + '"'
            for i in (["external-input"] if "external-input" in mods else [])
        )
        new_test = (
            "/// pack-windows.sh 临时树（不提交）：manifest 只启用 external-input。\n"
            "    #[test]\n"
            "    fn default_mods_manifest_matches_pack() {\n"
            "        let m = default_mods_manifest();\n"
            '        let mut ids: Vec<&str> = m["mods"]\n'
            "            .as_object()\n"
            '            .expect("mods 必须是对象")\n'
            "            .keys()\n"
            "            .map(|k| k.as_str())\n"
            "            .collect();\n"
            "        ids.sort();\n"
            "        assert_eq!(ids, vec![" + ids + "]);\n"
            "    }\n"
        )
        cli = cli[: match.start()] + new_test + cli[match.end():]
    write_text(cli_path, cli)

    # --- desk-pet 契约依赖并回 sibling path（只改导出到临时树的这一份 manifest）
    #
    # desk-pet 的 Cargo.toml 用全 SHA 的 git 依赖钉 live2d-ai-mod-system 与 l2d
    # （file:///home/skystar/Live2D-Ai-companion @ 3a92b002；M1R 的独立绑定，Mod 仓
    # 自己的 manifest 保持不动）。临时树里宿主用的是 path 版同名 crate，两份同名
    # crate 会让 &DeskPetFactory 转不成宿主的 &dyn ModFactory（E0277）。发布包要的是
    # 「一份二进制里只有一份契约」，所以这里把导出后的这两条并回 sibling path；
    # 其余 git 依赖不碰。
    if "desk-pet" in mods:
        manifest = wtree.parent / INFO["desk-pet"][0] / "Cargo.toml"
        if not manifest.is_file():
            die("找不到导出的 desk-pet manifest：" + str(manifest))
        manifest_text = read_text(manifest)
        desk_pet_paths = {
            "live2d-ai-mod-system": "../Live2D-Ai/crates/live2d-ai-mod-system",
            "l2d": "../Live2D-Ai/crates/l2d",
        }
        for dep_name, rel_path in desk_pet_paths.items():
            resolved = (manifest.parent / rel_path).resolve()
            if not (resolved / "Cargo.toml").is_file():
                die("desk-pet 的 " + dep_name + " 路径不对：" + str(resolved)
                    + " 下没有 Cargo.toml")
            dep_re = re.compile(
                r"(?m)^" + re.escape(dep_name)
                + r"\s*=\s*\{[^}\n]*git\s*=\s*\"file:///home/skystar/Live2D-Ai-companion\""
                + r"[^}\n]*\}\s*$")
            found = dep_re.search(manifest_text)
            if not found:
                die("desk-pet manifest 里找不到 git 依赖锚点：" + dep_name)
            manifest_text = (manifest_text[:found.start()]
                             + dep_name + ' = { path = "' + rel_path + '" }'
                             + manifest_text[found.end():])
        write_text(manifest, manifest_text)
        note("desk-pet 契约依赖并回临时树 path：live2d-ai-mod-system / l2d")

    note("glue 完成：链入 " + str(count) + " 个 Mod（工厂数 " + str(count) + "）")
    return count


def copy_tree_contents(src: Path, dst: Path) -> None:
    dst.mkdir(parents=True, exist_ok=True)
    for item in sorted(src.iterdir()):
        target = dst / item.name
        if item.is_dir() and not item.is_symlink():
            shutil.copytree(item, target, symlinks=True, dirs_exist_ok=True)
        else:
            shutil.copy2(item, target, follow_symlinks=False)


def archive_paths(wtree: Path, paths: list, dest: Path) -> None:
    dest.mkdir(parents=True, exist_ok=True)
    p1 = subprocess.Popen(["git", "-C", str(wtree), "archive", "HEAD", *paths],
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    p2 = subprocess.Popen(["tar", "-x", "-C", str(dest)], stdin=p1.stdout)
    assert p1.stdout is not None
    p1.stdout.close()
    rc2 = p2.wait()
    rc1 = p1.wait()
    if rc1 != 0 or rc2 != 0:
        die("导出 " + " ".join(paths) + " 失败（git archive rc=" + str(rc1)
            + "，tar rc=" + str(rc2) + "）")


def validate_release_zip(zip_path: Path) -> None:
    """重开最终形态 zip：CRC、完整条目、资产白名单、RC manifest 与空人设缺一不可。"""
    with zipfile.ZipFile(zip_path) as zf:
        bad = zf.testzip()
        if bad is not None:
            die("zip CRC 校验失败：" + bad)
        missing = sorted(set(ZIP_REQUIRED_PATHS) - set(zf.namelist()))
        if missing:
            die("zip 缺必需条目：" + "、".join(missing))
        unexpected_assets = []
        for name in zf.namelist():
            normalized = name.replace("\\", "/")
            if normalized.endswith("/"):
                continue
            if (normalized.casefold().startswith(ASSET_PUBLISH_ROOTS)
                    and normalized not in ASSET_PUBLISH_ALLOWLIST):
                unexpected_assets.append(name)
        if unexpected_assets:
            die("assets/models 与 assets/actions 只允许明确发布白名单，拒绝条目："
                + "、".join(sorted(unexpected_assets)))
        manifest = json.loads(zf.read("pack-manifest.json"))
        if manifest.get("version") != PACKAGE_VERSION:
            die("pack-manifest.json 版本不是 " + PACKAGE_VERSION)
        config = tomllib.loads(zf.read("live2d-ai.toml").decode("utf-8"))
        if config.get("persona", {}).get("system_prompt") != "":
            die("最终包 [persona].system_prompt 必须为空")


def write_release_zip(dist_dir: Path, zip_path: Path) -> tuple[Path, str]:
    """先打临时 zip 并全检；已有正式 zip/SHA256 时拒绝覆盖或删除。"""
    sha_path = zip_path.with_name(zip_path.name + ".sha256")
    existing = [str(path) for path in (zip_path, sha_path) if path.exists()]
    if existing:
        die("正式产物已存在，拒绝覆盖或删除：" + "、".join(existing)
            + "；请先人工备份/移动旧产物或换输出位置")
    tmp_zip = zip_path.with_name("." + zip_path.name + "." + str(os.getpid()) + ".tmp")
    tmp_sha = sha_path.with_name("." + sha_path.name + "." + str(os.getpid()) + ".tmp")
    try:
        with zipfile.ZipFile(tmp_zip, "w", zipfile.ZIP_DEFLATED, compresslevel=6) as zf:
            for base, dirs, files in os.walk(dist_dir):
                dirs.sort()
                for name in sorted(files):
                    full = Path(base) / name
                    # zip 内不带 dist 目录名前缀；从刚落好的干净 stage 打包。
                    zf.write(full, os.path.relpath(full, dist_dir))
        validate_release_zip(tmp_zip)
        digest = hashlib.sha256(tmp_zip.read_bytes()).hexdigest()
        write_text(tmp_sha, digest + "  " + zip_path.name + "\n")
        os.replace(tmp_zip, zip_path)
        os.replace(tmp_sha, sha_path)
        return sha_path, digest
    finally:
        # 只清理本次隐藏临时文件；第二次 replace 失败时已验证的 zip 保留人工处理。
        tmp_zip.unlink(missing_ok=True)
        tmp_sha.unlink(missing_ok=True)


def main() -> int:
    here = Path(__file__).resolve().parent
    repo_root = Path(git(here, "rev-parse", "--show-toplevel").stdout.strip())

    parser = argparse.ArgumentParser(
        prog="pack-windows.sh",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        description=PACKAGE_VERSION + " 带 Mod 的 Windows 完整包：固定提交 + 交叉编译 + dist/ + 校验 zip",
        epilog=(
            "前置条件：\n"
            "  * 六个兄弟仓库：/home/skystar/live2d-ai-mod-<id>（external-input\n"
            "    local-tts local-engine a2a cosyvoice3-tts desk-pet）。每个都必须含本脚本\n"
            "    PINNED 里的固定完整提交；缺仓库或缺提交 = 硬失败（不 HEAD、不回退、\n"
            "    不 clone）。不下载 Melo / CosyVoice3 权重；cosyvoice3-tts 是 Windows\n"
            "    专属（不依赖 WSL2），权重与参考音色不进包，sidecar 脚本随包在\n"
            "    tools/cosyvoice3/。\n"
            "  * Windows 目标：本机唯一可走通 x86_64-pc-windows-gnu。需要 rustup target\n"
            "    add x86_64-pc-windows-gnu，且 ~/.local/bin 下有 MSYS2 mingw64 的\n"
            "    x86_64-w64-mingw32-{gcc,ar,dlltool,ld,windres} shim；脚本自动设置\n"
            "    CC/AR/LINKER 三个环境变量。MSVC 目标只尝试一次并记录缺 lib.exe/link.exe\n"
            "    的原文（工具链没装，不当作脚本失败）。\n"
            "  * Flutter SDK 在 ~/flutter（可用 --flutter-bin 覆盖）与 trunk 0.21+ 在 PATH。\n"
            "  * 磁盘：--target-dir 缺省 ~/.cache/win-pack-target（0.4.6 交付用\n"
            "    ~/.cache/win-pack-target-046）；可用 < 4G 直接停，不删任何共享 target。\n"
            "    脚本按阶段清理该目录并在结束时删除（--keep-target 保留）。\n"
            "\n"
            "产物（<dist>/）：live2d-ai-desktop.exe（六个 Mod 编进 exe，\n"
            "特征 packed-mods；不是旁边的 dll）、live2d-ai.toml（由仓库 example 生成的\n"
            "空密钥模板）、mods.json（出厂只启用 external-input）、README.txt、\n"
            "web/（Flutter 构建）、web/render/（l2d-wasm-demo 的 /render wasm 产物）、\n"
            "assets/models/（仅 tracked 白名单）、assets/actions/、mods/（仅当临时树有\n"
            "文件夹 Mod）、tools/cosyvoice3/（cosyvoice3-tts 的 Windows sidecar 安装脚本；\n"
            "不含权重 / 参考音色，用户自备）。\n"
            "报告：stdout 摘要 + dist/pack-logs/report-<base7>.txt（dist/ 已忽略）。"
        ),
    )
    parser.add_argument("--base", default="HEAD", metavar="REF",
                        help="临时 worktree 的基线（默认 HEAD；必须是已提交 ref）")
    parser.add_argument("--dist", default=str(repo_root / "dist/windows"), metavar="DIR",
                        help="产物目录（默认 <repo>/dist/windows）")
    parser.add_argument("--target-dir", default=os.environ.get(
        "CARGO_TARGET_DIR", str(Path.home() / ".cache" / "win-pack-target")), metavar="DIR",
                        help="CARGO_TARGET_DIR（默认 ~/.cache/win-pack-target）")
    parser.add_argument("--sibling-root", default=os.environ.get("PACK_SIBLING_ROOT", "/home/skystar"),
                        metavar="DIR", help="兄弟仓库父目录（默认 /home/skystar）")
    parser.add_argument("--flutter-bin", default=os.environ.get(
        "FLUTTER_BIN", str(Path.home() / "flutter/bin/flutter")),
                        metavar="PATH", help="flutter 可执行文件（默认 ~/flutter/bin/flutter）")
    parser.add_argument("--no-zip", action="store_true",
                        help="只生成解压目录，不生成 dist/" + PACKAGE_ZIP_NAME)
    parser.add_argument("--keep-temp", action="store_true", help="保留临时 worktree（调试用）")
    parser.add_argument("--keep-target", action="store_true", help="保留 target 目录（调试用）")
    parser.add_argument("--skip-cargo", action="store_true",
                        help="跳过 cargo 检查/编译（调试用，必须同时 --no-zip）")
    parser.add_argument("--skip-linux-check", action="store_true",
                        help="跳过 Linux 主机目标 check（调试用，交付禁用）")
    parser.add_argument("--skip-msvc-check", action="store_true",
                        help="跳过 MSVC 目标 check（调试用；上一轮失败原文已记录时）")
    parser.add_argument("--skip-flutter", action="store_true",
                        help="跳过 Flutter Web 构建（调试用，必须同时 --no-zip）")
    parser.add_argument("--skip-trunk", action="store_true",
                        help="跳过 /render wasm 构建（调试用，必须同时 --no-zip）")
    args = parser.parse_args()
    if (args.skip_cargo or args.skip_flutter or args.skip_trunk) and not args.no_zip:
        parser.error("--skip-cargo/--skip-flutter/--skip-trunk 只能与 --no-zip 同用；"
                     "正式模式不得生成缺组件的 " + PACKAGE_ZIP_NAME)

    dist_dir = Path(args.dist).resolve()
    log_dir = Path(repo_root) / "dist" / "pack-logs"
    target_dir = Path(args.target_dir)
    sibling_root = Path(args.sibling_root)
    flutter_bin = Path(args.flutter_bin)
    log_dir.mkdir(parents=True, exist_ok=True)
    target_dir.mkdir(parents=True, exist_ok=True)

    # 基线：必须是本仓库可解析的已提交 commit；只取提交树，脏工作树不影响。
    base_sha = git(repo_root, "rev-parse", "--verify", "--quiet", args.base + "^{commit}",
                   check=False).stdout.strip()
    if not base_sha:
        die("--base '" + args.base + "' 不是本仓库里的已提交 ref（请用提交哈希或分支名）")
    if git(repo_root, "cat-file", "-e", base_sha + ":crates/live2d-ai-desktop/src/main.rs",
           check=False).returncode != 0:
        die("提交 " + base_sha + " 里没有 crates/live2d-ai-desktop/src/main.rs"
            + "——不像是 0.3/0.4 的树")
    if git(repo_root, "status", "--porcelain").stdout.strip():
        warn("当前工作树有未提交改动；本脚本只取 --base 指向的已提交树，这些改动不会进包")

    worktrees_before = len([
        line for line in git(repo_root, "worktree", "list", "--porcelain").stdout.splitlines()
        if line.startswith("worktree ")
    ])
    orig_https_proxy = os.environ.get("https_proxy") or os.environ.get("HTTPS_PROXY") or ""

    tmp = Path(tempfile.mkdtemp(prefix="live2d-ai-pack.",
                                dir=os.environ.get("TMPDIR", "/tmp")))
    wtree = tmp / "Live2D-Ai"
    stage = tmp / "stage"
    chained: list = []
    stages: list = []

    def stage_snapshot(label: str) -> None:
        """阶段快照：target 体积 + 磁盘可用（报告里逐条列出，便于复盘磁盘）。"""
        try:
            du = subprocess.run(["du", "-sh", str(target_dir)],
                                capture_output=True, text=True).stdout.split()
            target_du = du[0] if du else "?"
        except OSError:
            target_du = "?"
        try:
            free = shutil.disk_usage(target_dir).free / (1024 ** 3)
        except OSError:
            free = 0.0
        line = ("阶段 " + label + "：target=" + target_du
                + "，磁盘可用 " + ("%.1fG" % free))
        note(line)
        stages.append(line)

    result = {
        "base": args.base,
        "base_sha": base_sha,
        "linux": "skip",
        "msvc": "skip",
        "gnu": "skip",
        "exe": "not_built",
        "exe_file": "",
        "exe_sha": "",
        "zip": "",
        "zip_sha256": "",
        "zip_sha256_file": "",
    }
    try:
        log("基线：" + args.base + " = " + base_sha + "；临时树 " + str(tmp))
        proc = git(repo_root, "worktree", "add", "--detach", str(wtree), base_sha, check=False)
        if proc.returncode != 0:
            die("git worktree add 失败（" + str(wtree) + "）："
                + (proc.stderr.strip() or proc.stdout.strip()))
        note("worktree 就绪（detached at " + base_sha + "）")

        # ------------------------------------------------ 兄弟仓库导出（固定完整提交）
        log("导出兄弟仓库（git archive <固定完整提交>；不克隆、不带 target/.git/权重）")
        for name in MOD_NAMES:
            # 仓库目录名 = INFO 里的 crate 名（workspace dep key），**不能**按
            # "live2d-ai-mod-" + Mod id 猜：cosyvoice3-tts 的仓库目录是
            # live2d-ai-mod-cosyvoice3（不带 -tts 后缀），猜出来的路径不存在。
            repo_dir = INFO[name][0]
            src = sibling_root / repo_dir
            sha = PINNED[name]
            dest = tmp / repo_dir
            export_repo_commit(src, sha, dest)
            chained.append(name)
            note("[chain] " + name + " ← " + str(src) + "（固定提交 " + sha + "）")
        note("链入（" + str(len(chained)) + "）：" + " ".join(chained)
             + "；全部为固定完整提交（不认 HEAD）")

        # ------------------------------------------------ 五步链 glue
        log("在临时树里按 two-repo-mods.md 第 4 节挂载"
            "（可选依赖 + packed-mods 特征 + 工厂表 + 缺省 manifest）")
        factory_count = patch_tree(wtree, chained)
        note("临时树工厂数：" + str(factory_count))
        stage_snapshot("整树挂载后（尚未编译）")

        env = clean_env()
        env["CARGO_TARGET_DIR"] = str(target_dir)
        env["CARGO_INCREMENTAL"] = "0"

        def target_dir_free_gb() -> float:
            try:
                return shutil.disk_usage(target_dir).free / (1024 ** 3)
            except OSError:
                return 99.0

        def clean_target_triple(triple: str) -> None:
            for sub in ("debug", triple):
                shutil.rmtree(target_dir / sub, ignore_errors=True)

        # ------------------------------------------------ 1) Linux check
        if not args.skip_cargo:
            # docs/versions/0.4.md §0.4.6：磁盘可用 < 4G 停止打包，不要去删别的缓存。
            free_gb = target_dir_free_gb()
            if free_gb < 4.0:
                die("磁盘可用 %.1fG < 4G：停止打包（按 0.4.6 纪律，不要删别的缓存）"
                    % free_gb)
            if args.skip_linux_check:
                note("--skip-linux-check：跳过 Linux 主机目标 check（调试用）")
            else:
                linux_log = log_dir / ("check-linux-" + base_sha[:7] + ".log")
                ok = run_logged(
                    "cargo check -p live2d-ai-desktop --features packed-mods"
                    "（Linux 主机目标）",
                    ["cargo", "check", "-p", "live2d-ai-desktop",
                     "--features", "packed-mods"],
                    linux_log, cwd=wtree, env=env, fatal=False)
                if not ok:
                    die("Linux 目标 cargo check 失败——先修 glue，别急着交叉编译（原文见 "
                        + str(linux_log) + "）")
                result["linux"] = "pass"
                shutil.rmtree(target_dir / "debug", ignore_errors=True)
                stage_snapshot("Linux check 后（已删 target/debug）")

            # -------------------------------------------- 2) MSVC（预期失败，记录原文）
            if args.skip_msvc_check:
                note("--skip-msvc-check：跳过（上一轮失败原文已记在 pack-logs）")
            elif target_installed(MSVC_TARGET):
                msvc_log = log_dir / ("check-msvc-" + base_sha[:7] + ".log")
                log("cargo check -p live2d-ai-desktop --features packed-mods"
                    " --target " + MSVC_TARGET
                    + "（已知缺 MSVC 原生工具链，ring 会失败）")
                ok = run_logged("MSVC check（预期失败）",
                                ["cargo", "check", "-p", "live2d-ai-desktop",
                                 "--features", "packed-mods",
                                 "--target", MSVC_TARGET],
                                msvc_log, cwd=wtree, env=env, fatal=False)
                if ok:
                    result["msvc"] = "pass"
                    note("意外：MSVC check 通过了（记录为 pass）")
                else:
                    result["msvc"] = "fail_toolchain"
                    eprint("    [record] MSVC 失败原文（头几条 error / 尾 12 行，全文 "
                           + str(msvc_log) + "）：")
                    try:
                        lines = msvc_log.read_text(
                            encoding="utf-8", errors="replace").splitlines()
                        errs = [ln for ln in lines if re.match(
                            r"^(error|error\[|  = note:.*(lib\.exe|link\.exe))", ln)]
                        for ln in errs[:6]:
                            eprint("      " + ln)
                        for ln in lines[-12:]:
                            eprint("      " + ln)
                    except OSError:
                        pass
            else:
                result["msvc"] = "skip_target_missing"
                note("未安装 rust-std " + MSVC_TARGET
                     + "，跳过（记录：Windows MSVC 工具链没装）")
            clean_target_triple(MSVC_TARGET)
            stage_snapshot("MSVC check 后（已删 target/debug + target/" + MSVC_TARGET + "）")

            # -------------------------------------------- 3) windows-gnu check + release exe
            if target_installed(GNU_TARGET):
                gnu = dict(env)
                gnu["PATH"] = (str(Path.home() / ".local/bin")
                               + os.pathsep + gnu.get("PATH", ""))
                gnu.setdefault("CC_x86_64_pc_windows_gnu", "x86_64-w64-mingw32-gcc")
                gnu.setdefault("AR_x86_64_pc_windows_gnu", "x86_64-w64-mingw32-ar")
                gnu.setdefault("CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER",
                               "x86_64-w64-mingw32-gcc")
                if not shutil.which(gnu["CC_x86_64_pc_windows_gnu"], path=gnu["PATH"]):
                    die("缺 " + gnu["CC_x86_64_pc_windows_gnu"]
                        + "（MSYS2 mingw64 shim）；windows-gnu 无法编 C 依赖")
                gnu_log = log_dir / ("check-gnu-" + base_sha[:7] + ".log")
                if run_logged("cargo check -p live2d-ai-desktop --features "
                              "packed-mods --target " + GNU_TARGET + "（GNU 交叉）",
                              ["cargo", "check", "-p", "live2d-ai-desktop",
                               "--features", "packed-mods",
                               "--target", GNU_TARGET],
                              gnu_log, cwd=wtree, env=gnu, fatal=False):
                    result["gnu"] = "pass"
                    shutil.rmtree(target_dir / GNU_TARGET / "debug", ignore_errors=True)
                    stage_snapshot("windows-gnu check 后（已删 target/" + GNU_TARGET + "/debug）")
                    build_log = log_dir / ("build-gnu-release-" + base_sha[:7] + ".log")
                    ok = run_logged(
                        "cargo build --release --features packed-mods --target "
                        + GNU_TARGET,
                        ["cargo", "build", "--release", "-p",
                         "live2d-ai-desktop", "--features", "packed-mods",
                         "--target", GNU_TARGET],
                        build_log, cwd=wtree, env=gnu, fatal=False)
                    if ok:
                        exe_src = (target_dir / GNU_TARGET / "release"
                                   / "live2d-ai-desktop.exe")
                        if exe_src.is_file():
                            stage.mkdir(parents=True, exist_ok=True)
                            shutil.copy2(exe_src, stage / "live2d-ai-desktop.exe")
                            result["exe"] = "built_gnu"
                            result["exe_sha"] = hashlib.sha256(
                                (stage / "live2d-ai-desktop.exe").read_bytes()).hexdigest()
                            proc = subprocess.run(
                                ["file", "-b", str(stage / "live2d-ai-desktop.exe")],
                                capture_output=True, text=True)
                            result["exe_file"] = proc.stdout.strip() or "file 不可用"
                            note("exe：" + result["exe_file"])
                            note("exe sha256：" + result["exe_sha"])
                        else:
                            result["exe"] = "build_ok_no_exe"
                            die("release build 成功但找不到 live2d-ai-desktop.exe"
                                "（产物不完整；原文见 " + str(build_log) + "）")
                    else:
                        # P0（2026-11-19）：exe 是发布包的**必需项**。以前这里只
                        # warn 然后继续组装，脚本最终返回 0 —— 一个「绿灯但没 exe」
                        # 的半成品包。现在直接失败；只拼 web/assets 请显式
                        # --skip-cargo（那时本段根本不跑）。
                        result["exe"] = "build_failed"
                        die("windows-gnu release build 失败——不组装半成品包"
                            "（原文见 " + str(build_log) + "）")
                    stage_snapshot("windows-gnu release build 后")
                else:
                    die("windows-gnu check 失败（这是本脚本的硬门槛；原文见 "
                        + str(gnu_log) + "）")
            else:
                result["gnu"] = "skip_target_missing"
                die("未安装 rust-std " + GNU_TARGET
                    + "：发 Windows 包必须有 exe（只拼 web/assets 请显式 --skip-cargo）")
        else:
            note("--skip-cargo：跳过全部 cargo 检查/编译")
            stage_snapshot("cargo 全部跳过")

        # ------------------------------------------------ /render wasm（trunk）
        trunk_dist = None
        if not args.skip_trunk:
            if not shutil.which("trunk"):
                die("找不到 trunk（或 --skip-trunk）")
            trunk_log = log_dir / ("trunk-" + base_sha[:7] + ".log")
            trunk_cwd = wtree / "crates/l2d-wasm-demo"
            ok = run_logged("trunk build（l2d-wasm-demo，/render 渲染面）",
                            ["trunk", "build"], trunk_log, cwd=trunk_cwd,
                            env=env, fatal=False)
            if not ok and orig_https_proxy:
                warn("trunk 离线失败；按 scripts/ignite.sh 的既有做法"
                     "用 CARGO_HTTP_PROXY 重试一次")
                env2 = dict(env)
                env2["CARGO_HTTP_PROXY"] = orig_https_proxy
                ok = run_logged("trunk build（带 CARGO_HTTP_PROXY 重试）",
                                ["trunk", "build"], trunk_log, cwd=trunk_cwd,
                                env=env2, fatal=False)
            if not ok:
                die("trunk build 失败（/render 是「现有网页 + wasm」的一部分，不跳过）")
            trunk_dist = trunk_cwd / "dist"
            if not (trunk_dist / "index.html").is_file():
                die("trunk build 成功但没有 " + str(trunk_dist / "index.html"))
            stage_snapshot("trunk build 后（wasm32）")
        else:
            note("--skip-trunk：web/render 不带")

        # ------------------------------------------------ Flutter Web
        flutter_web = None
        if not args.skip_flutter:
            if not os.access(flutter_bin, os.X_OK):
                die("找不到 Flutter：" + str(flutter_bin)
                    + "（--flutter-bin 或 --skip-flutter）")
            flutter_log = log_dir / ("flutter-" + base_sha[:7] + ".log")
            fenv = dict(env)
            fenv["PATH"] = (str(Path.home() / "flutter/bin") + os.pathsep
                            + fenv.get("PATH", ""))
            flutter_cwd = wtree / "shell/flutter"
            run_logged("flutter pub get", [str(flutter_bin), "pub", "get"],
                       flutter_log, cwd=flutter_cwd, env=fenv, fatal=True)
            run_logged(
                "flutter build web --release --base-href /app/ --no-web-resources-cdn",
                [str(flutter_bin), "build", "web", "--release", "--base-href",
                 "/app/", "--no-web-resources-cdn"],
                flutter_log, cwd=flutter_cwd, env=fenv, fatal=True)
            flutter_web = flutter_cwd / "build/web"
            if not (flutter_web / "index.html").is_file():
                die("flutter build 成功但没有 " + str(flutter_web / "index.html"))
            stage_snapshot("flutter build web 后")
        else:
            note("--skip-flutter：web/ 只带 web/render（若有）")

        # ------------------------------------------------ 组装 stage
        log("组装产物（先拼临时 stage，成功后再替换 " + str(dist_dir) + "）")
        stage.mkdir(parents=True, exist_ok=True)
        (stage / "web").mkdir(parents=True, exist_ok=True)
        if flutter_web is not None:
            copy_tree_contents(flutter_web, stage / "web")
        if trunk_dist is not None:
            copy_tree_contents(trunk_dist, stage / "web/render")
        # 资产只按白名单导出；最终 zip 再逐项复核，重命名与文件类型均不能绕过。
        archive_paths(wtree, sorted(ASSET_PUBLISH_ALLOWLIST), stage)
        if not (stage / "assets/models/README.md").is_file():
            warn("assets/models/README.md 不在导出里（检查基线的 tracked 白名单）")
        # 0.6.0：Windows 原生 sidecar 安装脚本随包（tools/cosyvoice3/）。
        # 只带脚本与说明；**不含**权重 / 参考音色 / .venv / 模型缓存，用户自备。
        if "cosyvoice3-tts" in chained:
            sidecar_src = tmp / "live2d-ai-mod-cosyvoice3" / "sidecar"
            if not (sidecar_src / "README.md").is_file():
                die("导出树里没有 live2d-ai-mod-cosyvoice3/sidecar/README.md"
                    "（PINNED 提交不对？cosyvoice3-tts 的 sidecar 脚本必须随包）")
            copy_tree_contents(sidecar_src, stage / "tools/cosyvoice3")
            note("tools/cosyvoice3/：cosyvoice3-tts sidecar 安装脚本"
                 "（不含权重 / 参考音色）")
        # 模板：由 example 生成，绝不拷维护者的 live2d-ai.toml / .env。
        example = wtree / "live2d-ai.toml.example"
        if not example.is_file():
            die("基线没有 live2d-ai.toml.example，无法生成空密钥模板")
        example_config = tomllib.loads(read_text(example))
        if example_config.get("persona", {}).get("system_prompt") != "":
            die("出厂模板 [persona].system_prompt 必须为空，不组装固定人设包")
        shutil.copy2(example, stage / "live2d-ai.toml")
        notes = wtree / "docs/versions/0.7.md"
        if not notes.is_file():
            die("基线没有 docs/versions/0.7.md，无法随包提供发布说明与限制")
        shutil.copy2(notes, stage / "RELEASE_NOTES.md")
        write_text(stage / "mods.json", PACKAGE_MODS_JSON)
        write_text(stage / "README.txt", PACKAGE_README)
        write_text(stage / "start-desk-pet-obs.cmd", DESK_PET_OBS_LAUNCHER)
        manifest = {
            "format": 1,
            "version": PACKAGE_VERSION,
            "base_sha": base_sha,
            "mod_pins": PINNED,
            "includes_bai": True,
        }
        write_text(stage / "pack-manifest.json",
                   json.dumps(manifest, ensure_ascii=False, indent=2, sort_keys=True) + "\n")
        note("包根：出厂配置 / 说明 / " + PACKAGE_VERSION + " manifest 已就位")
        # 临时树若有文件夹 Mod（缺省提交没有），才带 mods/。
        mods_tracked = git(wtree, "ls-tree", "-r", "--name-only",
                           "HEAD", "mods").stdout.strip()
        if mods_tracked:
            archive_paths(wtree, ["mods"], stage)
            note("mods/：随基线带了文件夹 Mod")
        else:
            note("mods/：临时树没有文件夹 Mod（缺省树不带，报告里写明）")

        # ------------------------------------------ 完整性终检（P0，2026-11-19）
        # 发布包入口**只**产完整包：exe / 网页 / 渲染面 / assets / 配置模板缺任何
        # 一项都非零退出，绝不把半成品当发布物。只拼一部分必须显式 --skip-*，
        # 那时对应项不参与检查（报告里也记 skip）。
        required = [
            stage / "README.txt",
            stage / "start-desk-pet-obs.cmd",
            stage / "RELEASE_NOTES.md",
            stage / "pack-manifest.json",
            stage / "mods.json",
            stage / "live2d-ai.toml",
            stage / "assets",
        ]
        if not args.skip_cargo:
            required.append(stage / "live2d-ai-desktop.exe")
        if not args.skip_flutter:
            required.append(stage / "web/index.html")
        if not args.skip_trunk:
            required.append(stage / "web/render/index.html")
        missing_items = [str(p.relative_to(stage)) for p in required if not p.exists()]
        if missing_items:
            die("产物不完整，缺：" + "、".join(missing_items)
                + "（发布包必须齐；只拼部分请显式 --skip-*）")
        note("完整性终检：exe / web/app / web/render / assets / 配置模板 全在")

        dist_dir.parent.mkdir(parents=True, exist_ok=True)
        if dist_dir.exists():
            shutil.rmtree(dist_dir)
        shutil.move(str(stage), str(dist_dir))
        log("产物已就绪：" + str(dist_dir))
        stage_snapshot("组装完成（dist 已就位）")

        # ------------------------------------------------ 可选 zip（正式路径 = 完整包 + CRC + SHA256）
        if not args.no_zip and result["exe"] == "built_gnu":
            zip_path = dist_dir.parent / PACKAGE_ZIP_NAME
            sha_path, zip_digest = write_release_zip(dist_dir, zip_path)
            result["zip"] = str(zip_path)
            result["zip_sha256"] = zip_digest
            result["zip_sha256_file"] = str(sha_path)
            log("zip（已重开校验 CRC / 必需条目）：" + str(zip_path))
            log("SHA256：" + str(sha_path))
        elif not args.no_zip:
            die("正式完整包没有 exe，不生成 zip")

        # ------------------------------------------------ 摘要 + 报告
        dist_files = sorted(
            str(p.relative_to(dist_dir)) for p in dist_dir.rglob("*") if p.is_file()
        )
        dist_du = "0"
        if dist_files:
            du = subprocess.run(["du", "-sh", str(dist_dir)],
                                capture_output=True, text=True).stdout.split()
            dist_du = du[0] if du else "0"
        report_lines = [
            PACKAGE_VERSION + " 带 " + str(len(MOD_NAMES)) + " 个 Mod 的 Windows 完整包（scripts/pack-windows.sh）",
            "主仓临时树基线（full）：" + base_sha + "（--base " + args.base + "）",
            "六个兄弟仓库固定提交（full，git archive <sha>）：",
        ]
        for name in MOD_NAMES:
            report_lines.append("  " + name + "  " + PINNED[name])
        report_lines.extend([
            "链入兄弟仓库（" + str(len(chained)) + "）：" + " ".join(chained),
            "临时树工厂数：" + str(factory_count),
            "Linux check：" + result["linux"],
            "windows-msvc check：" + result["msvc"]
            + "（缺 MSVC 原生工具链时这是预期结果）",
            "windows-gnu check：" + result["gnu"],
            "exe：" + result["exe"],
            "",
            "阶段快照（target 体积 / 磁盘可用；脚本按阶段清理）：",
        ])
        report_lines.extend(stages)
        report_lines.extend([
            "",
            "清理顺序：Linux check 后删 target/debug；MSVC 后删 target/debug + target/<msvc>；",
            "windows-gnu check 后删 target/<gnu>/debug 再 release；结束删整个 target",
            "（--keep-target 保留）。" if not args.keep_target else "（--keep-target：target 保留）。",
        ])
        if result["exe_file"]:
            report_lines.append("exe file：" + result["exe_file"])
        if result["exe_sha"]:
            report_lines.append("exe sha256：" + result["exe_sha"])
        report_lines.append("产物：" + str(dist_dir) + "（" + dist_du + "）")
        if result["zip"]:
            report_lines.append("zip：" + result["zip"])
            report_lines.append("zip sha256：" + result["zip_sha256"])
            report_lines.append("zip sha256 文件：" + result["zip_sha256_file"])
        report_lines.append(
            "Windows 实机：本脚本未执行；构建成功不代表 stop/TTS/桌宠或 Windows 真机验收已通过。"
            "已知限制见包内 RELEASE_NOTES.md。")
        report_lines.append("")
        report_lines.append("产物清单（最多 80 个文件）：")
        report_lines.extend(dist_files[:80])
        report_path = log_dir / ("report-" + base_sha[:7] + ".txt")
        report_path.write_text("\n".join(report_lines) + "\n", encoding="utf-8")
        print("\n".join(report_lines), flush=True)
        log("报告：" + str(report_path))
        return 0
    finally:
        if args.keep_temp:
            print("[info] --keep-temp：临时树保留在 " + str(tmp), flush=True)
        else:
            if wtree.exists():
                subprocess.run(["git", "-C", str(repo_root), "worktree",
                                "remove", "--force", str(wtree)], capture_output=True)
            shutil.rmtree(tmp, ignore_errors=True)
            print("[info] 临时树已删除：" + str(tmp), flush=True)
        if args.keep_target:
            print("[info] --keep-target：target 目录保留在 " + str(target_dir), flush=True)
        else:
            shutil.rmtree(target_dir, ignore_errors=True)
            print("[info] target 目录已删除：" + str(target_dir), flush=True)
        worktrees_after = len([
            line for line in git(repo_root, "worktree",
                                 "list", "--porcelain").stdout.splitlines()
            if line.startswith("worktree ")
        ])
        if worktrees_after == worktrees_before:
            print("[info] git worktree list 已恢复原状（"
                  + str(worktrees_after) + " 个）", flush=True)
        else:
            warn("git worktree list 数量 " + str(worktrees_before) + " -> "
                 + str(worktrees_after) + "（预期恢复原状）")


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(130)
