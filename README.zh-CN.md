# Live2D-Ai

> **面向 Windows 11 的原生 Live2D + AI 表演应用，采用类似《我的世界》的「本体 + Mod」架构。**
> 本体开箱即可作为 AI 对话与表演应用，驱动任意通用人形 Live2D 皮套；桌宠、长期记忆、本地语音引擎、外部接入等能力以独立 Mod 仓库扩展，保持主仓和各 Mod 仓都干净、易维护。

[English (README.md)](./README.md)

---

## 核心理念：像《我的世界》一样分层

很多 AI 皮套项目把渲染、桌宠窗口、记忆库、语音引擎和第三方接口全部揉成一个大泥球，越改越难维护。**Live2D-Ai 坚持「本体最小闭环 + 独立 Mod 扩展」：**

- **本体（本仓库）**：开箱即用。双击启动、拖入 Live2D 皮套、填上 OpenAI 兼容的 LLM / TTS / ASR 密钥即可对话与表演。
- **Mod 生态（独立仓库）**：桌宠窗口、长期记忆、CosyVoice3、外部弹幕/事件接入、A2A 等能力各自独立维护，通过版本化本机协议（`live2d-ai-mod-protocol`）接入本体，互不污染。

```text
用户输入（文字 / 麦克风语音识别）
   │
   ▼
LLM 对话（OpenAI 兼容接口）──► 正文优先流式上屏，不被语音卡住
   │
   ▼
导演系统（按句生成表情与动作指令）
   │
   ▼
TTS 语音合成（OpenAI 兼容 / DeepSeek / 本地 TTS）──► 声卡播放 + 实时口型同步
   │
   ▼
Live2D 渲染器（Ayagami + wgpu）──► 共享内存原生纹理（最高 240 FPS）
   │
   ▼
Windows 原生桌面界面（Flutter Desktop）◄──► 外置进程型 Mod（协议 v2）
```

---

## 主要特性

### Windows 11 原生体验
- **高清高帧率渲染**：按窗口尺寸与系统 DPI 动态出帧，经 `wgpu` 双异步读回 → 三槽共享内存 → Flutter Windows 原生 `PixelBufferTexture` 呈现，设置页支持 **60 / 120 / 144 / 240 FPS** 热切换。
- **自由缩放与拖动**：缩放（最高 300%）与拖动由宿主渲染器在满舞台画布内统一计算，没有隐形裁切框，透明边缘自然叠加在自定义背景上。
- **全拖放交互**：
  - 直接将 `.model3.json` 文件或**整个模型文件夹**拖进窗口即可导入并热切换皮套（文件夹含多个模型时自动弹窗选择）。
  - 直接将 `.png` / `.jpg` / `.jpeg` / `.webp` 图片拖进舞台或主题页即可立即应用并持久化为背景。
- **内置语音输入（ASR）**：原生 Windows 麦克风录音（Win32 `waveIn`，16 位单声道 PCM WAV），对接 DeepSeek `/v1/tools/asr`，识别文字自动回填输入框。
- **清晰反馈与热生效**：正文优先显示、API 密钥修改后热加载生效；鉴权失败（401）、超时、网络或 TTS 故障均直接在聊天区给出清晰提示并支持就地重试。

### 通用皮套与干净内核
- **零专有 Cubism SDK 依赖**：基于开源 [Ayagami](https://github.com/AyagamiDev/ayagami)（MIT / Apache-2.0）+ `wgpu` 渲染。
- **通用人形皮套**：不绑定单一角色，支持导入任意合法获取的 Live2D `.model3.json` 模型；源码仓仅附带最小白模参考样例（`bai`），用户导入的模型保存在本地模型库。
- **本体零硬编码 Mod**：默认构建不包含任何内置 Mod 实现；例如「切换到桌宠」按钮仅在安装并启用桌宠 Mod 后动态出现。

---

## Mod 生态（独立仓库）

| Mod | 仓库地址 | 说明 |
|---|---|---|
| **桌宠（Desk Pet）** | [live2d-ai-mod-desk-pet](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-desk-pet) | 桌面透明置顶桌宠窗口（点击穿透、气泡、OBS 绿幕） |
| **长期记忆（Memory）** | [live2d-ai-mod-memory](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-memory) | 本地长期对话记忆扩展 |
| **CosyVoice3 语音** | [live2d-ai-mod-cosyvoice3](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-cosyvoice3) | 本地 CosyVoice3 语音合成桥接 |
| **本地 TTS（Melo）** | [live2d-ai-mod-local-tts](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-local-tts) | 本地 MeloTTS 进程启动器 |
| **本地推理引擎** | [live2d-ai-mod-local-engine](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-local-engine) | 本地模型服务进程启动管理 |
| **外部事件接入** | [live2d-ai-mod-external-input](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-external-input) | 外部弹幕 / Webhook / 第三方消息注入 |
| **A2A 协议** | [live2d-ai-mod-a2a](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-a2a) | Agent-to-Agent 协议扩展 |
| **角色卡（旧版）** | [live2d-ai-mod-persona](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-persona) | 历史角色卡 Mod |
| **语音输入（旧版）** | [live2d-ai-mod-voice-input](https://github.com/yuhanwanli99-cpu/live2d-ai-mod-voice-input) | 历史 ASR sidecar Mod（现已内置于本体） |

---

## 快速开始（Windows 11 x64）

### 方式一：直接使用便携包
1. 下载并解压 Windows 便携 ZIP（可用 `SHA256SUMS.txt` 校验完整性）。
2. 双击 `live2d-ai-launcher.exe`（发行包未签名，SmartScreen 可能提示）。
3. 把你的 Live2D 模型文件夹直接拖进窗口，在 **设置 → 模型服务 / 密钥** 填好 API 密钥即可开始对话。

### 方式二：纯 Windows 从源码构建（无需 WSL2）

**环境要求：**
- Windows 11 x64 + Visual Studio 2022 C++ Build Tools
- Rust 工具链
- Flutter Desktop for Windows（`3.50+`）

```powershell
# 1. 编译 Rust 本地宿主
cargo build -p live2d-ai-desktop --release

# 2. 编译 Flutter Windows 原生应用
Push-Location shell\flutter
flutter pub get
flutter build windows --release -t lib/launcher_main.dart
Pop-Location

# 3. 打包为 Windows 便携 ZIP（可选）
.\scripts\pack-native-windows.ps1 `
  -Version 0.8.0-rc.8 `
  -HostExe target\release\live2d-ai-desktop.exe `
  -LauncherDir shell\flutter\build\windows\x64\runner\Release
```

---

## 仓库目录结构

```text
crates/
  live2d-ai-core           纯状态机与核心逻辑（无 I/O）
  live2d-ai-runtime        LLM、TTS、ASR、对话引擎与导演编排
  live2d-ai-desktop        无窗本地宿主（HTTP/WS 接口、声卡播放、共享内存渲染）
  l2d                      Live2D 模型解析与 wgpu 离屏渲染（Ayagami）
  l2d-preset               表情与动作预设运行时
  live2d-ai-mod-system     Mod 接口与生命周期注册表
  live2d-ai-mod-protocol   宿主 <-> 进程型 Mod 版本化协议（协议 v2）
  live2d-ai-mod-template   新 Mod 开发模板
shell/flutter/             Windows 原生 Flutter 界面 + Win32 原生纹理/拖放/录音桥接
packaging/windows/         Windows 安装包、清单与打包脚本
```

---

## 开源协议与素材说明

- **项目代码**：采用 [AGPL-3.0-only](LICENSE) © 2026 Sakura Motion Project（唯一公开开源协议）。遵守 AGPL-3.0 条款即可商用；如需免除 AGPL 开源义务的商业授权，需另行签署书面商业协议，详见 [COMMERCIAL-LICENSE.md](COMMERCIAL-LICENSE.md)（联系 QQ：`338438383`）。
- **第三方组件声明**：见 [NOTICE](NOTICE) 与 [CREDITS.md](CREDITS.md)。
- **Live2D 模型与贴图**：不在 AGPL 授权范围内，请自行合法获取并导入。源码仓白模样例（`assets/models/bai`）须遵守 [`assets/models/bai/MODEL_LICENSE.md`](assets/models/bai/MODEL_LICENSE.md)，不可视为再分发授权；范围说明见 [LICENSE-SCOPE.md](LICENSE-SCOPE.md)。
- **渲染栈**：基于开源 Ayagami，不包含 Live2D 官方专有 Cubism Core SDK。
