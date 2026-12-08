# Contributing to Live2D-Ai

> 状态：2026-12-06（0.8 收口）重写。旧版描述 Python/Android 双端与「Web 主导线」，
> 那些目录已归档；现行形态是 **Windows 11 x64 原生启动器 + 无窗宿主**。
> 现行契约与工作线见 [`docs/architecture/CURRENT.md`](docs/architecture/CURRENT.md)。

## 项目主线

Rust 核心（`crates/`）+ Flutter Desktop 前端（`shell/flutter/`：`lib/launcher_main.dart`
启动器入口与会话窗口），发行形态是 Windows 原生包（便携 ZIP / setup.exe）。
增强能力只经 Mod 边界（`live2d-ai-mod-system`）接入。

Web（`--web`、`/app/`、`scripts/ignite.sh`）自 0.8 起**不再是发布形态**：
路由与源码暂留过渡（先停发、后分期删源码，见 [`docs/versions/0.8.md`](docs/versions/0.8.md)）。

## 开发环境

- **WSL2**：Rust 1.98.1，全部 cargo 构建与测试；宿主交叉目标 `x86_64-pc-windows-gnu`。
- **Windows**：Flutter **3.50.1**（本机 `D:\flutter`）构建启动器；运行原生包做肉眼验收。
- **打包**：Python 3 + 7-Zip；`scripts/pack-native-windows.ps1` 产出 ZIP / setup.exe / 清单 / 外部哈希。

## 门禁（提交前最小集）

```bash
cargo test -p live2d-ai-desktop
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p xtask -- rust-ratio
cargo run -p xtask -- code-stats --check --only docs

cd shell/flutter
flutter analyze
flutter test
```

已知基线（2026-12-06）：Rust clippy 剩 3 条 `collapsible_if`（`mod_external` / `mods_scan` /
`mods_routes` 安装段）；Flutter test 剩 17 条源码扫描 / design-token / Mod 注册表门禁失败；
docs 预算基线 45,071 > 45,000。**修复前不得宣称全绿**，也不得用「有测试文件」代替验收。

## Windows 原生包

```bash
cargo build -p live2d-ai-desktop --release --target x86_64-pc-windows-gnu
cd shell/flutter && flutter build windows --release -t lib/launcher_main.dart
pwsh scripts/pack-native-windows.ps1 -Version 0.8.0-rc.7 -Variant noskin -HostExe <host.exe> \
  -LauncherDir shell/flutter/build/windows/x64/runner/Release -OutDir build/native/out \
  -RustcVersion 1.98.1 -FlutterVersion 3.50.1 -SourceHost <sha> -SourceLauncher <sha> -Python py -BuildSetup
pwsh scripts/test-install-transaction.ps1 -PayloadDir <payload>
```

- 启动器入口必须是 `lib/launcher_main.dart`（默认 `lib/main.dart` 是 Web 壳，编不过 Windows）。
- 包内文档/清单在 `packaging/windows/`；真机验收清单见
  [`packaging/windows/ACCEPTANCE-WIN11-x64.md`](packaging/windows/ACCEPTANCE-WIN11-x64.md)。

## 不要提交

- 密钥（真源 `.env`，**永不入库**）、聊天记录、用户模型/背景/音频、本地配置文件。
- 构建产物（`shell/flutter/build/`、`target/` 已在忽略里）。

## 红线（细节与理由见 `AGENTS.md`）

- 前端**不得**复制核心逻辑（状态机 / 动作仲裁 / LLM-TTS 协议），不得直接持有密钥。
- 链路错误必须**同时**进 `tracing` 与 WS `error` 帧，且两处的 `code` 是同一个字符串。
- 新能力必须经 `live2d-ai-mod-system` 接入；已删除/休眠的动作通道不得恢复。
- 支持口径是 **Windows 11 x64**、发行包**未签名**；文档不得改写成「已签名 / 全平台」。

Contributions to project-owned code are accepted under AGPL-3.0-only. By submitting a
contribution, you confirm that you have the right to provide it under that license.
