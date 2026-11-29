# 进程型 Mod 能力协议 2（宿主 ↔ 外置 Mod，2026-11-29 / 0.8.0-rc.4）

> 0.8 的桌宠是第一个**完全离开宿主仓**的功能包。它与宿主的唯一编译期共享物是
> `crates/live2d-ai-mod-protocol`（数据形状 + 纯函数，不含两边实现）。本文是运维与
> 复验者视角的契约摘要；实现真源是该 crate 与
> `D:/live2dai/artifacts/s6-desk-pet/DESIGN-protocol-2-v1.md`。

## 版本与兼容边界

| 清单 `protocol` | 宿主行为 |
| --- | --- |
| schema 1（无字段） | 原方式：进程 + stdout `READY`，不注入环境变量，不出现在运行时状态端点 |
| `"1"` | schema 2 基础进程包：同上 |
| `"2"` | 能力协议：注入启动上下文 → hello 握手 → 能力调用 / 事件流；出现在 `GET /api/v1/mods/runtime` |
| 其它 | 拒绝启动，`failed[].reason` 写明「协议不兼容」与支持范围 |

## 启动上下文（宿主注入子进程环境）

`LIVE2D_MOD_HOST_URL` / `LIVE2D_MOD_TOKEN` / `LIVE2D_MOD_ID` / `LIVE2D_MOD_VERSION` /
`LIVE2D_MOD_PROTOCOL=2` / `LIVE2D_MOD_INSTANCE`。令牌一次性、只对本实例有效；
进程退出或停用即退休（再用回 403 `host_context_missing`，未知令牌 401）。

## 端点（本机回环 + Bearer 令牌）

- `POST /api/v1/mod-runtime/hello` → `Welcome`（宿主版本、授予能力、会话、模型目录、
  播放快照、前端权威快照、mods.json 里的自有配置）；协议不符 → 409。
- `POST /api/v1/mod-runtime/ready`：窗口与能力就绪（与 stdout READY 分开）；
  `error` / `close` 分别上报失败与正常关窗（不杀进程）。
- `POST /api/v1/mod-runtime/call`：`playback.snapshot` / `speech.recognize` /
  `model.catalog` / `config.get` / `config.patch` / `app.open_session` /
  `session.say` / `event.snapshot`。方法级失败回 200 + `ok:false` + 稳定错误码；
  能力未注入 → `capability_unavailable`（不假装成功）。
- `GET /api/v1/mod-runtime/events`（WS）：连接后**先发权威 snapshot**，再增量
  `event`（宿主前端 hub 的全局 seq，不重编号）、30Hz `playback`、5s `heartbeat`；
  环不覆盖 / epoch 不符 → `resync`；停用前发 `shutdown`，≤2s 后 kill。
- `GET /api/v1/mods/runtime`（只读）：每个协议 2 实例的 `pid/protocol/instance/
  handshake(spawned|ready|error|exited)/function_ready/window/last_error/closed/
  log_tail`。崩溃/被外部杀的进程在下次状态查询时如实变 `exited`，不伪装 ready。

## 续接语义（旧事件不重复执行）

客户端记住最后处理过的 `seq`，重连带 `after`；宿主先发快照、再补发 `seq>after`
的环内事件（环容量 256）。**重连快照只采纳状态、不推进去重游标**（否则补发会被
全部判重）；`resync` 快照才是权威游标（无条件采纳）。客户端对 `seq<=last_seq`
的事件一律丢弃并记日志。

## 桌宠侧接回方式（复用而非重写）

`desk-pet.exe` 读启动上下文 → hello → 用既有能力构造器把协议客户端装进
`pet::caps` 的五条能力（播放/语音/模型目录/自有配置/打开会话）+ readiness + say +
前端事件 hub → 复用 `pet::runtime::spawn_pet_thread` 开真正的 Live2D 桌宠窗 →
上报 ready。窗、气泡、命中/穿透、右键菜单、换肤、按住说话、OBS 绿幕全部沿用
桌宠仓原实现；宿主侧没有第二份桌宠代码。

## 失败与生命周期

- 进程拉起、协议握手、功能就绪三段分别可见；启动门 = READY（5s）+ hello（5s），
  失败 kill/清理并进 `failed[].reason`。
- 停用/卸载：先 shutdown 帧，再 kill；桌宠收到 shutdown 关窗并正常退出（退出码 0）。
- 宿主不可达（连续 30s / 401）→ 桌宠 `FAIL host_unreachable` 退出，不留孤儿窗。

## 复验入口（0.8.0-rc.4 自验）

脚本与证据在 `D:/live2dai/artifacts/s6-desk-pet/`：
`s6-verify-final.ps1`（最终 ZIP 上生命周期/特性/断线/探针）、`s6-regress.ps1`
（rc.3 的 M2/M3/M5 回归）、`s6-pack.ps1`（发布候选包）。总计 50/50 通过（详见
`logs/final-summary.json`）。
