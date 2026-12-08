# Live2D-Ai

**0.8.0-rc.7 收口候选（未发布）** — 面向 **Windows 11 x64** 的本地优先 **Live2D 皮套 ↔ AI 对话**接入服务。

实际发行形态是 **Windows 原生启动器 + 会话窗口 + 无窗宿主**；产品核心仍是三块，其余都在 Mod 边界后面：

1. **一路表演 LLM**（`[llm]`，纯对话）
2. **二路导演**（按句清洗，这一句上屏、送 TTS，并按原文出动作）
3. **一个原生前端**（启动器 + 会话窗口：渲染、动作、设置、对话）

**文本 → LLM（纯对话）→ TTS → 口型 → 原生窗口里的 Live2D**

本包**未签名**，SmartScreen 可能提示；请用 `SHA256SUMS.txt` 核对下载（见 [packaging/windows/README.txt](packaging/windows/README.txt)）。
0.8 起 Web（`--web`、`/app/`）**不再是发布形态**，路由只为过渡保留（见 [docs/versions/0.8.md](docs/versions/0.8.md)）。


出厂不设人设。基础发行包不含任何模型；源码仓有白模开发样例（条约见 [`assets/models/bai/MODEL_LICENSE.md`](assets/models/bai/MODEL_LICENSE.md)，**不是**作者授权再分发）。其余模型由你合法取得后自行导入，只留在本机模型库，不写入仓库。

克隆主仓、填好 `[llm]` / `[tts]` 就能编译并跑，不需要旁边再克隆 Mod。云端 TTS 也不需要本机 Melo。

> English (default): [README.md](./README.md)
> 现行契约：[docs/architecture/CURRENT.md](docs/architecture/CURRENT.md)

---

## 功能

### 核心链路
- **LLM 纯对话** — OpenAI 兼容 `/chat/completions`（SSE）。请求体不含 tools / function calling（有回归测试）。`[llm].mode` 只有 `cloud | local`。
- **TTS 属于核心** — OpenAI 兼容 `/audio/speech`；端点来自 `live2d-ai.toml` 的 `[tts]`，可以是云端 API。`[tts].mode` 缺省 `local`（本机 Melo 地址 `http://127.0.0.1:8091/v1`）。
- **一句一单元** — 按真实句读切分；口型由逐句音频与音量包络驱动。
- **导演在核心里**，常开，没有启用开关。动作走 `action_cue` → 渲染面 `preset`。`action_tx` 仍休眠。
- **纯 reducer**（`live2d-ai-core`）— epoch 闸门 + 闩锁，无 IO、无 async。
- **Supervisor** — 独立线程 + 事件循环推进 turn。

### Live2D 与界面
- **渲染** — [Ayagami](https://github.com/AyagamiDev/ayagami)（MIT OR Apache-2.0）+ wgpu；Rust 基线**不依赖** Live2D Cubism 专有 SDK。
- **原生窗口** — Flutter Desktop 启动器 + 会话窗口；宿主无窗运行，经本机 WS 提供渲染/状态。
- **Web 渲染路径（仅过渡）** — `/render` 与 `/models/*`（`l2d-wasm-demo`）；不随 Windows 包分发，也不再是发布形态。
- **0.3.11 已落地**：启动前这一页只有三类操作——勾选本次确认哪些**已编进二进制的** Mod、预启动开或关（缺省关）、以及由此算出的三个数字（已注册 / 本次确认 / 本次拉起）。点「进入」后播放加载动画，按勾选调用现有启停接口，再对当前 `[llm]` / `[tts]` 地址各探测一次（只报告，不改档），然后进入 `/app/`。自动预启动撤掉，也不再为本地 TTS 空等 600 秒。执行单 [`docs/plans/PLAN-0.3.11-launcher-2026-10-20.md`](docs/plans/PLAN-0.3.11-launcher-2026-10-20.md)。
- **0.3.13 已落地**（0.3.12 只预检、不执行；0.3.13 起进入时启动）：启动器扫描工作目录 `mods/<id>/mod.toml`，列出「已发现 / 不可用（原因）」；点「进入」时，勾选的 `process` / `with_app` 会**启动本目录里的程序**（`on_demand` 只记勾选），扫描与「刷新」仍不执行。子进程不经过 shell、不传密钥，父进程退出时收到 `SIGTERM`。工厂仍 0，Mod 不会被编回缺省二进制。执行单 [`docs/plans/PLAN-0.3.13-folder-spawn-2026-10-21.md`](docs/plans/PLAN-0.3.13-folder-spawn-2026-10-21.md)。

### Mod
- trait 注册中心（`live2d-ai-mod-system`）留在主仓。**缺省构建的工厂数是 0**（`AVAILABLE_MOD_FACTORIES` 为空，`default_mods_manifest` 的 `mods` 是空对象）。`external-input` 与 `local-tts-melo` 都不再缺省启用，也没有被编进缺省二进制。
- 九个实现各自一个公开源码仓库（0.7.0 随包 6 个；`persona` / `voice-input` / `memory` 为 legacy），主仓不依赖它们。没有动态加载器，也没有打包好的二进制 Mod。要加进正在跑的进程，把仓库放到主仓同级，再按 [`docs/architecture/two-repo-mods.md`](docs/architecture/two-repo-mods.md) §4 重新编译。`mods.json` 只能开关**已经编进去**的 id。往 `mods/` 放文件夹、让启动器看见并记住勾选的步骤见 [`docs/mods-user.md`](docs/mods-user.md)：0.3.13 起点「进入」会启动勾选的文件夹程序；它仍不是把代码载入主进程。

  | 公开仓库 | id |
  | --- | --- |
  | [live2d-ai-mod-external-input](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-external-input) | `external-input` |
  | [live2d-ai-mod-persona](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-persona) | `persona`（legacy，0.7.0 起不随包） |
  | [live2d-ai-mod-voice-input](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-voice-input) | `voice-input`（legacy，0.7.0 起不随包） |
  | [live2d-ai-mod-memory](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-memory) | `memory`（legacy，0.7.0 起不随包） |
  | [live2d-ai-mod-local-tts](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-local-tts) | `local-tts-melo` |
  | [live2d-ai-mod-local-engine](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-local-engine) | `local-engine` |
  | [live2d-ai-mod-a2a](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-a2a) | `a2a` |
  | [live2d-ai-mod-cosyvoice3](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-cosyvoice3) | `cosyvoice3-tts` |
  | [live2d-ai-mod-desk-pet](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-desk-pet) | `desk-pet` |

- 未挂载时这些路由回 **404**，`error.code = "mod_disabled"`，不打 LLM、不 `say`：`POST /api/v1/external/chat`、`POST /api/v1/voice/transcript`、`GET /.well-known/agent-card.json`、`POST /api/v1/a2a`。
- `local-tts-melo` 只拉起外部 Melo 进程，不写 `[tts]`。权重不在公开仓库里。缺省构建不会自动拉起 Melo。
- `local-engine` 只拉起进程（program / args_json / workdir / launch_mode），不写 `[llm]` / `[tts]`，不探活。设置里不显示这张卡。
- CosyVoice 的 `local-tts`、`local-llm`、`wallpaper`、`pet-desktop` 已删除或封存，**不要挂回**。见 [`docs/architecture/ARCHIVED-mods.md`](docs/architecture/ARCHIVED-mods.md)。用户自己的舞台/壳背景（`DisplayPrefs`）还在。
- 导演 crate 还在主仓，但已退出工厂表，**不要再注册成 Mod**。
- Mod 失败只关掉该 Mod，主链路继续。

### 平台与支持口径
- **支持形态：Windows 11 x64**（原生启动器 + 无窗宿主）。
- Windows 10 / ARM64 / 32 位本期不承诺。
- 开发与构建：WSL2 编 Rust 宿主，Windows 侧编 Flutter Windows 启动器。
- 包**未签名**：如实披露，不承诺消除 SmartScreen 提示。

---

## 快速开始

### 用 Windows 包（受支持形态）

发布形态是 `scripts/pack-native-windows.ps1` 产出的 **Windows 11 x64 原生包**（便携 ZIP + 可选 setup.exe）。
先核对 `SHA256SUMS.txt`，解压后双击 `live2d-ai-launcher.exe`；启动器负责拉起无窗宿主。
包**未签名**，SmartScreen 可能提示；包内**不含任何皮套模型**，请自行合法取得并解压，打开会话后在「皮套库」选择 `.model3.json` 导入并使用。已导入的皮套可就地切换。原生窗口支持舞台缩放和外观、本地会话历史，以及对话/语音独立自检。桌宠等独立 Mod 通过启动器的「功能包」安装和管理。
详见 [packaging/windows/README.txt](packaging/windows/README.txt) 与 [Win11 x64 验收清单](packaging/windows/ACCEPTANCE-WIN11-x64.md)。

### 从源码构建

前置：Rust **1.98.1**（宿主需 `x86_64-pc-windows-gnu`）、Flutter **3.50.1**（Windows desktop）、Python 3（打包）、7-Zip（仅 setup.exe 需要）。

```bash
# 1) 宿主（WSL2；链接器用 WSL 的 mingw gcc）
cargo build -p live2d-ai-desktop --release --target x86_64-pc-windows-gnu
# 2) 启动器（Windows；入口必须是 launcher_main.dart）
cd shell/flutter && flutter pub get && flutter build windows --release -t lib/launcher_main.dart
# 3) 打包（加 -BuildSetup 出 setup.exe）
pwsh scripts/pack-native-windows.ps1 -Version 0.8.0-rc.7 -Variant noskin \
  -HostExe target/x86_64-pc-windows-gnu/release/live2d-ai-desktop.exe \
  -LauncherDir shell/flutter/build/windows/x64/runner/Release \
  -OutDir build/native/out -RustcVersion 1.98.1 -FlutterVersion 3.50.1 \
  -SourceHost <sha> -SourceLauncher <sha> -Python py -BuildSetup
```

0.8 起 Web 构建（`--web`、`/app/`、`scripts/ignite.sh`）**不再是发布形态**，路由只为过渡保留；不要用它做验收。

### 宿主 CLI（开发 / 工具）

无窗宿主仍保留少量开发参数；`--web` 仅为过渡 Web 路径保留，不是发布形态：

```bash
--web [--http-port P]    # 启动宿主本地控制面与原生帧流，兼容旧 Web 路径
```

原生第二壳已经不在构建里：`--chat` / `--window-smoke` / `--model-smoke` / `--pet-mode` / `--benchmark*` 都没有了。还在的工具项：

```bash
--audio-smoke [--audio-smoke-secs S] [--audio-smoke-silence]   # 音频冒烟
```

### 测试
```bash
cargo test --workspace --all-targets
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

---

## 架构（crates）

```
crates/
  l2d                      Live2D 渲染（Ayagami + wgpu）
  live2d-ai-core           纯 reducer 状态机
  live2d-ai-runtime        LLM / TTS / 对话 / 设置
  live2d-ai-desktop        Supervisor + Web API
  l2d-wasm-demo            Web WASM 渲染
  live2d-ai-mod-system     Mod trait / 注册
  live2d-ai-mod-director   规则表已迁入核心；不要再注册成 Mod
  live2d-ai-mod-template   新 Mod 脚手架
```

七个 Mod 实现不在这棵树里。文档索引：[docs/README.md](./docs/README.md)

---

## 许可与资产

- **项目自有代码：** [AGPL-3.0-only](LICENSE) © 2026 Sakura Motion Project——项目自有代码的**唯一**公开许可证。照 AGPL 履约即可商业使用，不需要另买许可。
- **想避开 AGPL 的源码义务？** 那不是第二份公开许可证，而是**商业付费 + 单独书面协议**，见 [COMMERCIAL-LICENSE.md](COMMERCIAL-LICENSE.md)。
- **第三方：** 见 [NOTICE](NOTICE)、[CREDITS.md](CREDITS.md)
- **Live2D 模型 / 贴图：** 不受 AGPL 覆盖；须合法取得并自行导入。出厂白模型**渲染必需的那几份已跟踪**（`bai.moc3`、`texture_00_4096.png`），条约见 [`assets/models/bai/MODEL_LICENSE.md`](assets/models/bai/MODEL_LICENSE.md)——**不是**作者授权再分发；用户导入的模型只留本机模型库、不进仓库。范围说明：[LICENSE-SCOPE.md](LICENSE-SCOPE.md)

渲染栈使用开源 Ayagami，而非 Live2D Inc. 的专有 Cubism Core SDK。若你自行加入第三方 Cubism 二进制，它们仍受 Live2D EULA 约束，且不属于本项目许可范围。
