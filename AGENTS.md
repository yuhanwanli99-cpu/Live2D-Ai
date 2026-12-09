# Live2D-Ai 开发指南（AGENTS.md）

> 历史沿革已归档至 `docs/history/AGENTS-legacy-2026-12-08.md`。**不要把版本流水账、历史审计或补丁记录重新写回本文件。**

## 1. 这个项目是什么

**Live2D-Ai 是一个 Live2D + AI 表演应用，架构思路类似《我的世界》（Minecraft）：**

- **本体（本仓库）**：开箱就能作为 AI 对话与表演应用，驱动任意通用人形 Live2D 皮套。
  核心闭环只有一件事：**用户输入 → LLM 对话 → TTS 语音 → 音频口型 + 表情/动作表演 → 原生窗口实时渲染**。
- **Mod 系统**：像 Minecraft 装 Mod 一样扩展上层功能（例如长期记忆、桌宠 Mod、外部输入等）。
  每个 Mod 独立维护在自己的仓库里，通过协议接入本体，保持**主仓库和各个 Mod 仓库都干净、解耦、好维护**。

## 2. 唯一权威仓库与开发环境

- **唯一主仓**：`D:\live2dai\Live2D-Ai`（纯 Windows 原生 Git 仓库，**WSL2 已彻底退役**）。
- **独立 Mod 仓库**：`D:\live2dai\mods\live2d-ai-mod-*`（9 个 Mod 各自独立 Git 仓库，均已迁至 Windows）。
- **环境准备**（每个新 PowerShell 终端先执行一次）：
  ```powershell
  . D:\live2dai\scripts\env.ps1
  ```
- **工具链位置**：Rust / Cargo 在 `D:\live2dai\tools\`，Flutter 在 `D:\flutter\`。
- **常用命令**：
  - 编译 Rust 宿主：`cargo build -p live2d-ai-desktop --release`
  - 运行 Rust 测试：`cargo test --workspace`
  - 编译 Windows 原生启动器：`cd shell\flutter; flutter build windows --release -t lib/launcher_main.dart`
  - 运行 Flutter 测试：`cd shell\flutter; flutter test`

## 3. 代码结构（本体边界）

- `crates/live2d-ai-core`：纯状态与核心逻辑（无 I/O）
- `crates/live2d-ai-runtime`：对话、分句、TTS、导演动作编排运行时
- `crates/live2d-ai-desktop`：Windows 无窗本地宿主服务（HTTP/WS API、模型管理、Live2D 渲染帧流）
- `crates/l2d`、`crates/l2d-preset`：Live2D 模型解析、wgpu 渲染与动作预设
- `crates/live2d-ai-mod-system`、`crates/live2d-ai-mod-protocol`、`crates/live2d-ai-mod-template`：Mod 注册表、进程协议与开发模板（主仓默认不内置任何具体 Mod 实现）
- `shell/flutter`：Windows 原生启动器与原生会话窗口（入口为 `lib/launcher_main.dart`）
- `packaging/windows`、`scripts/`：Windows 安装包与打包脚本

## 4. 改代码的硬性原则

1. **守住“本体 vs Mod”边界**：
   - 本体只做好“对话 + 语音口型 + 动作表演 + 皮套管理 + Mod 接入协议”。
   - 不要把具体 Mod 的业务（比如桌宠窗口逻辑、长期记忆数据库等）塞回主仓；如果 Mod 缺能力，优先在 `live2d-ai-mod-protocol` 补清晰、通用的协议接口。
2. **只做 Windows 原生形态，但必须复用完整 Flutter UI**：
   - 浏览器网页托管（用浏览器打开 `/app/`）已退役，不再维护浏览器发布链。
   - **严禁另起炉灶写一套阉割版简易窗口**：`shell/flutter/lib/` 原来的完整 UI（`AppShell`、聊天、8 大设置页、模型库导入/切换、导演、外观、Mod 面板、`.env` 密钥、诊断）必须通过替换 7 个 `package:web` 适配文件直接跑成 Windows 原生桌面窗口，取代 `lib/launcher/session_*.dart` 的残缺替代窗。
3. **改透、删干净，不堆补丁**：
   - 修改一个问题时，找到根因直接改掉，删掉废弃的旧路径。
   - **禁止**为了“怕破坏旧逻辑”保留两套并行实现，或到处加兜底开关。

## 5. 沟通与完工铁律（必须遵守）

1. **全程说人话**：
   - 计划、注释、汇报全部使用直白、简洁的中文。
   - **禁止**使用内部黑话和审计公文体（如“收口候选 / 棘轮 / 假绿灯 / 同槽接力 / 单点 / 零写盘零下发 / 口径对齐”等）。
2. **先对齐“用户能感受到什么变化”**：
   - 动手前，用 2～3 句话讲清楚：**现在用户遇到什么具体问题 → 准备改哪里 → 改完后用户打开软件能看到什么效果**。
3. **禁止“打在棉花上”草草收尾**：
   - 只改边缘代码、跑几个 mock 替身单测、再附一段“未在真机验证”的免责声明，**一律不算完工**。
   - 如果改动没有真正解决用户的核心问题，或者卡在缺少真实环境/密钥/模型，**直接坦白说清卡点**，绝不包装成“已完成”。
4. **汇报只写四点**（言简意赅，不写长篇流水账）：
   - **改了什么**（文件与核心改动）
   - **为什么这么改**（根因与删掉的旧包袱）
   - **怎么验证的**（实际跑过的命令与结果）
   - **还差什么**（如果完全解决就写“无”）
