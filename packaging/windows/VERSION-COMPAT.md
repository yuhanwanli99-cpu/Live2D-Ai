# 版本兼容与回退说明（0.8.0）

| 项 | 0.7.0-rc.1 | 0.8.0 |
| --- | --- | --- |
| 日常入口 | live2d-ai-desktop.exe（自动开浏览器） | live2d-ai-launcher.exe → 原生启动器 |
| 会话 | 浏览器 /app/ | Flutter 原生会话窗口 |
| 宿主 | 编入 6 个 Mod | 空 Mod；功能包外置（desk-pet 另发，本 noskin 包不含） |
| 配置 | live2d-ai.toml + mods.json | 同文件同键（旧 [persona] 卡字段需删） |
| 功能包安装 | —（无外置进程包） | 启动器「安装功能包」或 POST /api/v1/mods/discovered |
| 桌宠 | 进程内静态 Mod | 独立进程包（另发）；协议 2 能力协议 |
| 模型/动作 | assets/models、assets/actions | 同布局 |
| Web/WASM UI | 浏览器入口 | 本包不含；Windows 产品入口只有原生启动器 |

## 协议兼容矩阵

| 包清单 protocol | 宿主 0.8.0 | 说明 |
| --- | --- | --- |
| （schema 1，无 protocol） | 可用 | 原方式运行，stdout READY 判据 |
| "1" | 可用 | schema 2 基础进程包，stdout READY 判据 |
| "2" | 可用 | 能力协议：启动上下文 + 握手 + 能力 + 事件流 |
| 其它 | 拒绝启动 | 安装结果 failed[].reason 写明「协议不兼容」与支持范围 |

## 回退路径

- 从 0.7 升级时**保留旧目录**：旧宿主 exe、旧 web/、日志与 README 原样留在那里，
  可作为回退路径；本包不写入旧目录。
- 用户数据（.env、live2d-ai.toml、mods.json、model_registry.json、assets\models\、logs\）
  由启动器/宿主按既有路径读写；升级安装不得覆盖或删除。
- 桌宠功能包可独立换版/卸载；基础包 SHA 在安装、换版、卸载前后不变。

## 兼容边界

- 协议不兼容的旧桌宠包（如 0.8.0-rc.3 的 1.0.0 空窗替身）不会启动，原因可见。
- 版本一致性：宿主 /api/v1/app/status 报告本包版本。
