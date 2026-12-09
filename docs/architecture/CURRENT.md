# Live2D-Ai 现行架构与产品现状（CURRENT.md）

> 历史沿革已归档至 [docs/history/CURRENT-legacy-2026-12-09.md](../history/CURRENT-legacy-2026-12-09.md)。本页只记录**当前生效**的产品形态与架构边界。

## 1. 产品定位

Live2D-Ai 是一个运行在 **Windows 11 x64** 上的原生 **Live2D + AI 表演应用**，采用类似《我的世界》的「本体 + Mod」分层：

- **本体（主仓）**：开箱即可完成通用人形皮套的 AI 对话与表演闭环：
  `用户输入（文字 / 麦克风 ASR）→ LLM 对话 → 导演按句出动作 → TTS 语音 + 口型 → 高清高帧率 Live2D 原生渲染`。
- **Mod 生态（独立仓库）**：桌宠窗口、长期记忆、本地语音引擎、外部输入、A2A 等能力各自维护在独立仓库中，通过本机协议（`live2d-ai-mod-protocol` v2）接入宿主。

## 2. 开发与运行环境（纯 Windows，已退役 WSL2）

- **唯一权威主仓**：`D:\live2dai\Live2D-Ai`
- **9 个独立 Mod 仓库**：`D:\live2dai\mods\live2d-ai-mod-*`
- **构建形态**：纯 Windows 原生（Rust `live2d-ai-desktop.exe` 无窗宿主 + Flutter Desktop `live2d-ai-launcher.exe` 完整 `AppShell` 界面）。
- **浏览器托管已退役**：不再发布 Web 界面；原版完整 Flutter UI 已全部迁移为 Windows 原生桌面窗口。

## 3. 关键运行链路

- **渲染与显示**：`wgpu` 双异步 staging buffer 读回 → 三槽 Windows 共享内存 → Flutter Windows `PixelBufferTexture` 原生纹理。支持按窗口物理像素动态调整分辨率、宿主侧统一缩放与拖动（无隐形裁切框）、以及 `60 / 120 / 144 / 240 FPS` 运行期热切换。
- **交互与持久化**：Win32 OLE `IDropTarget` 原生支持拖入 `.model3.json` / 模型文件夹（自动导入并热切换，多模型弹窗选择）与背景图片（立即应用并单独落盘，不串改其他设置草稿）。
- **对话与语音**：正文优先上屏不被 TTS 阻塞；密钥修改后热加载；异常（缺密钥、401、超时、TTS 失败等）直接在聊天区给出清晰提示与重试；Windows 原生 `waveIn` 录音对接 `POST /api/v1/voice/asr`（DeepSeek 官方 ASR）。
- **Mod 边界**：主仓默认编译 0 个内置 Mod 实现；界面中的 Mod 专属入口（如「切换到桌宠」）仅在对应 Mod 安装且启用时动态显示。
