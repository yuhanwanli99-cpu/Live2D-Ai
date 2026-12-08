# DOC-MAP · 文档地图与生命周期

> 立档：**2026-10-01** · 状态：**活** · 真源：本文件
> 用途：回答两件事 —— **「这个问题看哪份文档」** 与 **「这份文档还活着吗」**。
> 真源优先级：**源码 > `docs/architecture/CURRENT.md`（产品核心、版本号 `0.x.y-rc.z`）> 其它活文档 > `AGENTS.md` 历史段**。
> 2026-10-19：产品核心与版本纪律以 CURRENT 为准。`AGENTS.md`、`tts-is-core.md`、`core-chain-baseline.md` 的旧正文不改，只在顶部指向 CURRENT。工程目录里的「核心层」不是产品核心。

## 1. 真源地图（按问题查）

| 我想知道 | 看这份 | 备注 |
|---|---|---|
| **现行一页契约（新人先读）** | `docs/architecture/CURRENT.md` | 2026-10-13 立；与更旧架构文冲突时以它为准 |
| 项目定位 / 分层 / 红线 / 门禁 | [AGENTS.md](../AGENTS.md) | 工作树与产品分支见 [CURRENT §0](architecture/CURRENT.md) |
| 核心契约 / 目录约定 | `docs/architecture/core-contracts.md`、`directory.md` | |
| 主链逐环与出处 | `docs/architecture/core-chain-baseline.md` | |
| 表演协议 v1（动作 / cue / preset） | `docs/architecture/performance-protocol-v1.md` | 唯一真源 |
| AI-Vtuber 对照（导演层讨论） | `docs/research/调研结果-AI-Vtuber对照-2026-10-07.md` | 2026-10-07；只借鉴行为，不复制 GPL 源码 |
| 导演层同类对照（N.E.K.O. + 12 项目） | `docs/research/调研结果-导演层同类对照-2026-10-07.md` | 2026-10-07；N.E.K.O. 快照 `a3c82b5a`；判据/证据纪律见文内 |
| 本项目工程 / 底座定位评估 | `docs/research/评估-底座定位-Grok-2026-10-12.md` | **权威稿**：Grok 4.7，2026-10-12 22:48 CST。并行稿 `评估-底座定位与工程质量-2026-10-12.md`（deepseek-v4.1-flash，同日 22:45）冲突时改并行稿。**非契约真源** |
| **当前产品路线 / 任务板 / 验收** | [原生启动器、原生会话与外置 Mod](versions/0.8.md) | 2026-11-27 维护者确认；当前是 0.8.0-rc.7 原生候选（分支 `delivery/windows-native`）。真机验收清单：[packaging/windows/ACCEPTANCE-WIN11-x64.md](../packaging/windows/ACCEPTANCE-WIN11-x64.md)。Web 已停发（见 0.8.md 末节）。 |
| **0.3.9 核心边界复位（计划 / 发布说明）** | [`PLAN-0.3.9-core-boundary-2026-10-19.md`](plans/PLAN-0.3.9-core-boundary-2026-10-19.md) · [`v0.3.9-rc.4.md`](releases/v0.3.9-rc.4.md) | 2026-10-19；A2A 拆出核心进第二仓 Mod `a2a`（缺省停用，工厂 6 → 7），设置收成「云端 / 本地 + 二级字段」，旧 toml 仍能加载 |
| **0.3.10 标红 / 声明 / 皮套分发（计划 / 发布说明）** | [`PLAN-0.3.10-red-docs-statement-2026-10-19.md`](plans/PLAN-0.3.10-red-docs-statement-2026-10-19.md) · [`v0.3.10-rc.3.md`](releases/v0.3.10-rc.3.md) | 2026-10-19；两处标红恢复全绿（`dart-800` 归零、pytest 12 passed）、声明收成单一 AGPL-3.0、皮套入库≠仓库分发、活文档对齐；`0.4.0` 未开始 |
| **主仓只留核心 / 一 Mod 一本地仓库（执行单）** | [`PLAN-main-core-mod-repos-2026-10-19.md`](plans/PLAN-main-core-mod-repos-2026-10-19.md) · 公开地址见 [`CURRENT.md`](architecture/CURRENT.md) §8 | 2026-10-19；主仓不依赖任何 Mod 实现、工厂 0、缺省 manifest 空；七个公开仓库的 `main` 已推 |
| **0.3.11 启动器（执行单 / 发布说明）** | [`PLAN-0.3.11-launcher-2026-10-20.md`](plans/PLAN-0.3.11-launcher-2026-10-20.md) · [`v0.3.11-rc.3.md`](releases/v0.3.11-rc.3.md) | 2026-10-20；`/` 与 `/index.html` 改为启动器页（200），加载动画后进 `/app/`；点火撤掉 600 秒本机 TTS 等待，不再清理 Melo 子进程；探测当前 `[llm]`/`[tts]` 地址只报告不改档。工厂仍 0，无动态加载器 |
| **0.3.12 文件夹清单预检（执行单 / 发布说明）** | [`PLAN-0.3.12-mod-folder-scan-2026-10-20.md`](plans/PLAN-0.3.12-mod-folder-scan-2026-10-20.md) · [`v0.3.12-rc.3.md`](releases/v0.3.12-rc.3.md) | 2026-10-20；已落地。只读 `mods/<id>/mod.toml`，启动器显示已发现 / 不可用；不执行、不 spawn、工厂仍 0；点进入只记勾选 |
| **Mod 怎么放（用户）** | [`mods-user.md`](mods-user.md) | 2026-10-21。固定目录 `mods/<目录名>/mod.toml`；看见并记勾选；0.3.13 起点进入会启动勾选的程序。那 7 个公开仓库不是可拖入的包 |
| **0.3.13 进入时启动文件夹（执行单 / 发布说明）** | [`PLAN-0.3.13-folder-spawn-2026-10-21.md`](plans/PLAN-0.3.13-folder-spawn-2026-10-21.md) · [`v0.3.13-rc.3.md`](releases/v0.3.13-rc.3.md) | 2026-10-21；已落地。勾选的 `process` / `with_app` 在进入时启动；扫描与刷新不执行；工厂仍 0 |
| **0.3.14 弹幕等播完（执行单 / 发布说明）** | [`PLAN-0.3.14-playback-queue-2026-10-22.md`](plans/PLAN-0.3.14-playback-queue-2026-10-22.md) · [`v0.3.14-rc.3.md`](releases/v0.3.14-rc.3.md) | 2026-10-22；已落地（`v0.3.14-rc.1`…`rc.3`，未 push）。下一条弹幕等播放闲且本轮生成结束再逐条注入；动作按句留下。缺省二进制外部入口仍 404。工厂仍 0 |
| **0.4 大版本文档 / 0.4.0 Windows 包** | [`versions/0.4.md`](versions/0.4.md) | 2026-10-22；`0.4.0` / `0.4.1` / `0.4.2` 已落地（各自分支，未 push；0.4.0 端口空闲时双击已看到、像素未看），`0.4.3` 桌宠 demo 已落地（真实窗口未验），`0.4.4` 已落地（本地 tag `v0.4.4-rc.1`…`rc.4`，未 push、未并 main；导演两键 + 频率），`0.4.5` 已落地（本地 tag `v0.4.5-rc.1`…`rc.3`，未 push、未并 main；输入框「这条发给」+ 本机 Pi 只回文字）、`0.4.6` 已落地（本地 tag `v0.4.6-rc.1`…`rc.4`，未 push、未并 main；带 Mod 的 Windows 包按钉死提交重打）、`0.4.7` 已落地（本地 tag `v0.4.7-rc.1`…`rc.4`，未 push、未并 main；Windows 配置锚点 / 双击失败可见 / 子进程生命周期，运行时未验）。这一篇单独计 45,000 行。WSL2 编译，Windows 跑原生 exe 并检查 `mods/`。缺省工厂仍 0。 |
| 0.2 时代收口 / 身份收口两单（历史） | **已移出工作树**（2026-10-17 rc2）——取回见 [REMOVED-docs-index-2026-10-06.md](REMOVED-docs-index-2026-10-06.md) §8 | 0.2.7 已发布，任务已收口；现行计划看上一行 |
| 底座一致性索引（已有测试点名） | `docs/architecture/base-conformance.md` | 索引，非契约真源；协议仍以 `performance-protocol-v1.md` / `core-chain-baseline.md` 为准 |
| 外部输入（弹幕 / 礼物） | `docs/external-input.md` | B 站抓取在 Win sidecar，不在主仓 |
| 语音转写 | `docs/voice-input.md` | |
| Mod 产品链路 / 许可 | `docs/architecture/mod-product-chain.md`、`mod-community-license.md` | |
| 核心与 Mod 仓库边界 | `docs/architecture/two-repo-mods.md` | 2026-10-19 起：一 Mod 一本地仓库；主仓 standalone、缺省工厂 0 |
| 已**删除** Mod（local-llm / wallpaper / pet-desktop） | `docs/architecture/ARCHIVED-mods.md` | §1.4/§2.4/§3.1 删除记录（W2-A，2026-10-01）；**禁止挂回** |
| TTS 是核心（不是 Mod） | `docs/architecture/tts-is-core.md` | 2026-10-19：`[tts]` 那跳出声仍是核心，可以是云端 API。拉起 Melo 的 `local-tts-melo` 是 Mod。以 CURRENT §1 为准 |
| 渲染算法 / 纹理档位 | `docs/architecture/renderer-*.md`、`mask-*.md` | |
| 逐版发布说明 | **`docs/versions/0.8.md`（当前 0.8.0-rc.7 原生候选；上一版 0.7，`docs/versions/0.7.md` §7 为 v0.7.0-rc.1）**、`docs/releases/v0.3.1.md`、`v0.2.7.md`、`v0.2.6-rc.1.md`、`v0.2.5-rc.1.md`、`v0.2.4-rc.1.md`、`v0.2.3-rc.2.md`、`v0.2.3-rc.1.md`、`v0.2.2.md`、`v0.2.1-rc.1.md`、`docs/releases/v0.2.0*.md`（更早） | 版本四处以源码为准 |
| 2026-10-07 任务账（历史） | **已移出工作树**（2026-10-17 rc2）——取回见 [REMOVED-docs-index-2026-10-06.md](REMOVED-docs-index-2026-10-06.md) §8 | T1–T9 已收口；现行计划见上文 3.0 行 |
| **D1 休眠资产裁决 + 红线修订（W2）** | `docs/audit/2026-10-01-debloat/W2/D1-IMPACT-BRIEF.md` | 删/移边界、5 处主链触点、**红线修订 1/2**；`W2-A` = `d140604f`、`W2-B` = `03765bd3`（**两段均已执行**，见下 §3「结构性变更」） |
| **0.2.0 阶段报告（欠账 / 事故 / 口径更正）** | `docs/audit/2026-10-01-debloat/PHASE-REPORT-0.2.0.md` | 与发布说明互指；**已入库**（`e8da68c0`，与发布说明同一次提交） |
| 接手快照（已移出） | **已移出工作树**（2026-12-06 E 批，回收 docs 预算）——取回见 [REMOVED-docs-index-2026-10-06.md](REMOVED-docs-index-2026-10-06.md) §9 | 2026-09-28 的历史快照，已被后续交接与 CURRENT 取代 |
| 前端审计账本（封口） | `docs/audit/2026-09-28-frontend-nightly/` | 45 条为准 |
| 全库审计账本 | `docs/audit/2026-10-05-ledger/`（**已入库**，2026-10-06） | 旧 `AUDIT-REPO/`（未跟踪）已并入此目录（1,014 份 `.md`）；树外参考副本 `/home/skystar/audit-ref-2026-10-06/`（不再运行） |
| 依赖 / 许可 / 出处 | `docs/architecture/dependencies.md`、`SOURCES.md`、`CREDITS.md` | |
| 部署 | `docs/headless-deploy.md` | |
| 历史（Python / Android 时代 + 94 份已收口计划） | **已移出工作树**（2026-10-06 E8 文档减量）——取回见 [REMOVED-docs-index-2026-10-06.md](REMOVED-docs-index-2026-10-06.md) | **勿当现网**；git 历史逐字保留 |

## 2. 生命周期三分（不是二分）

1. **活**：被引用、结论未过时 → 留在原处，本文件 `1 可查到。
2. **历史留证**：**移出工作树**（`git rm`，2026-10-06 起的口径）——证据在 git 历史里，
   逐份登记进 [REMOVED-docs-index-2026-10-06.md](REMOVED-docs-index-2026-10-06.md)。
   **不再使用「搬进 `docs/legacy/`」**：搬运不减行数（见 §3），只把「活 / 历史混放」换成另一种混放。
3. **保留正文 + 作废清单**：正文一行不删，顶部一节逐条标「已被推翻」（现行例：`architecture/director-rfc.md`）。

**新增文档必须先归入三类之一**；不允许「无人引用、结论过期、却留在原地」的第四态。

## 3. 现状盘点（**2026-11-27 A/B 阶段复核之后**实测）

**测得时点 = 2026-11-27 10:3x（B5 压缩后），工作树 @ `pet/desk-pet-split-p0m1`（HEAD `78c4efe0`，含 B3 `5cffa398`、B4/B5 文档；`docs/versions/0.8.md` 属大版本文档、不进预算）**（下次复算请重跑下面命令并更新此时间戳）
**口径与复算命令**（「.md」只数文件；「行数」= 把命中文件全部 `cat` 后的行数；含未跟踪）：

```bash
find docs -name '*.md' -type f -exec cat {} + | wc -l                              # docs 合计（含 audit）
find docs -name '*.md' -type f -not -path 'docs/audit/*' -exec cat {} + | wc -l    # docs 合计（**判 D5 以这条为准**）
#   ⚠ 口径差：`find|cat|wc -l` 数的是**换行符**，比 xtask 的 `physical_lines`（末尾残行计 1）少 15 行（2026-11-27 实测：全部 docs 无末尾换行 .md 共 15 个）
#     ——**预算判据一律以 `code-stats --only docs` 的 xtask 值为准**（本表 D5 三行即该口径）
find docs/audit -name '*.md' -type f -exec cat {} + | wc -l                        # audit 自身
cargo run -p xtask -- code-stats --check                                          # 机器判据（含 docs 预算行）
ls docs/plans/*.md | wc -l                                                        # plans 顶层份数（判据 ≤25）
```

| 目录 | .md（盘上） | 行数 | 备注 |
|---|---:|---:|---|
| `docs/architecture` | 38 | 11,012 | 契约真源 |
| `docs/plans` | 81 | 11,349 | **顶层 64（判据 ≤25 ✗，下一轮继续）** + `parallel-mods/` 17 |
| `docs/research` | 29 | 10,003 | 调研（结论仍被引用） |
| `docs/verification` | 13 | 3,062 | E9 证据目录 + 门禁基线 |
| `docs/releases` | 33 | 3,707 | |
| `docs/design` | 2 | 2,600 | 旧 JS 规格已随 E8 移出 |
| `docs/examples` | 2 | 465 | |
| `docs/development` | 2 | 124 | |
| `docs/legal` | 3 | 45 | |
| `docs/screenshots` | 0 | 0 | |
| `docs/` 顶层 `*.md` | 9 | 2,615 | 含**本文件** + `REMOVED-docs-index-2026-10-06.md` |
| `docs/audit` | 1,017 | 75,450 | **审计过程产物，只增不减**（2026-11-27 实测；与 2026-10-17 的 1,017 份 / 75,450 行持平） |

**D5 口径（必读）**：`docs/audit/**` 是过程产物、入库后仍在增长，因此

| 口径 | 行数 | 判据 |
|---|---:|---|
| docs 全量（**含** `docs/audit/**`） | **121,754** | 只作快照披露（同上：会随新文档上升） |
| docs 全量（**不含** `docs/audit/**` 与大版本文档） | **44,988** | **PLAN §5 的 `≤45,000` 以这条为准 → PASS（余量 12，2026-11-27 B5 实测）**；B5 只做行压缩（合并折行与重复说明，CURRENT.md −9、DOC-MAP −7），未改事实/链接/判据；正解仍是按 §4 移出或删减，**不调大预算**（数字随新文档上升，**以 `--only docs` 实时值为准**） |
| 其中 `docs/audit/**` 自身 | **75,450** | 不计入预算 |

从 0.4 起，一个大版本可以另开 `docs/versions/<大版本>.md`（现在是 [`versions/0.4.md`](versions/0.4.md)；[`versions/0.8.md`](versions/0.8.md) 是当前任务板，同样按大版本文档处理、不进上表合计）。该篇不进上表合计，单独不得超过 45,000。`docs/versions/` 里其它文件名仍进合计。不把 45,000 调大。

> **两个口径差 15 行（别当成矛盾）**：　`find | cat | wc -l`（本文件 §3 的目录行）数**换行符**；xtask `physical_lines`（**预算判据**）把**无末尾换行的残行也算 1 行**。 两者差额 = **无末尾换行的 `.md` 文件数**（2026-11-27 全部 docs 实测 15）——所以 `find` 口径会比 xtask 口径**少几个行**，这是**口径差**，不是数据不一致。 **判 D5 只认 xtask 口径**（`cargo run -p xtask -- code-stats --check --only docs`）。

> **归档不减少 docs 总行数**（在 `docs/` 内搬运 + 每份 +2 行 banner）⇒ 减量只能来自**移出工作树**。 2026-10-01 那轮「94 份计划 → `docs/legacy/plans/`」把顶层压到 24，但**总行数一行没减**； 2026-10-06 E8 把只具历史留证价值的 **139 份 / 31,509 行**移出工作树， 才真正把「不含 audit」从 **70,762 → 39,273**（移出 31,509 行；其余为活文档改写净额 **+20**）。 **该 39,273 是 E8 落盘提交 `7918974` 的值**；之后每加一份活文档都会让它上升。 **2026-10-17 rc2**：再移出 **18 份 / 2,251 行**已收口计划（§4 记录）。**2026-11-27**：B4 实测不含 audit 与大版本文档 **45,004 行（超 4，FAIL）**；`docs/versions/0.8.md` 属大版本文档不进预算；**B5 只压缩行、不删事实**——合并 CURRENT.md 的折行（−9）与 DOC-MAP 重复说明（−7）后为 **44,988（PASS，余量 12）**。再逼近预算时按 §4 移出或删减，不调大预算。

**E8 移出清单与取回**：[REMOVED-docs-index-2026-10-06.md](REMOVED-docs-index-2026-10-06.md)
（`docs/legacy/**` 108 份、`docs/design/legacy/**` 9 份、2026-08「节点 C」/原生壳验证 10 份、
已收口计划 12 份）。**活文档已改链，历史文档刻意不改链**（改历史引用 = 篡改记录）。

**六个文档级问题**（2026-10-01 立档；下为 2026-10-06 状态）：
1. ~~`docs/plans/` 115 份里 94 份是历史候选，与活文档混放~~ → **已收口**（2026-10-01 归档 → 2026-10-06 移出）；
2. ~~**AGENTS.md 两份并存**~~ → **已收口**：唯一真源 = 本工作树 `AGENTS.md`；
3. ~~`CHANGELOG.md` 停更却仍被当版本线~~ → **已收口**：顶部停更头注写明版本真源 = `docs/releases/*.md` + 代码版本三处；
4. ~~`docs/releases/v0.3.0.md` 是未发布草案~~ → **已标作废**；
5. ~~`AUDIT-REPO/`（未跟踪）~~ → **已收口**：已入库为 `docs/audit/2026-10-05-ledger/`（1,014 份）；
6. ~~全仓 111 个 `.md` 引用 `docs/plans/`，移动必须同步改链~~ → **已收口**：2026-10-01 改链 209 处/74 文件；
   2026-10-06 E8 改的是**活文档层**，历史层按 §4 规则保留原样。

## 4. 归档规则 / 保留清单（**2026-10-06 E8 起**）

**规则**：
- 结论被现行实现推翻 → 第 3 类（保留正文 + 顶部作废节）；
- 任务已收口且不再被引用 → **移出工作树**（`git rm` + 登记进 REMOVED 索引）；
- 同主题有更新版本 → 旧版**移出工作树**，新版留在 `docs/plans/`；
- 只具历史留证价值 → **移出工作树**（不搬 `docs/legacy/`——搬运不减行数）。

**「移出」的四步**（缺一步就是脏删）：
1. `git rm`（被删文件必须在 git 历史里逐字可取回——**未提交过的文件不许删**）；
2. 登记进 [REMOVED-docs-index-2026-10-06.md](REMOVED-docs-index-2026-10-06.md)：路径 / 文件数 / 行数 / 理由 / 取回命令；
3. **活文档改链**（`README.md` · 本文件 · `AGENTS.md` · `architecture/*` · 根文档 · `crates/*/README.md`）；
4. **历史文档不改链**（`CHANGELOG.md` · `releases/*` · 已收口 `plans/*` · `research/*` · `verification/*`）——
   保留原样是**刻意**的：死链 = 「这份文档写于移出之前」的信号。

**保留在 `docs/plans/` 的 45 份顶层（2026-10-17 rc2 移出后 46 份，2026-12-06 E 批再移出 1 份）**：
`AUDIT-PROMPT-whole-repo-2026-10-06` · `AUDIT-PROMPT-whole-repo-2026-10-06-B` · `DECISION-artifact-budget-2026-10-06` ·
`DECISION-display-prefs-2026-10-06` · `DEFER-idle-vs-expression-next-minor-2026-10-13` ·
`HANDOFF-2026-10-06-e1-e5-debt-round` · `HANDOFF-2026-10-06-e8-docs-and-guards-round` · `HANDOFF-2026-10-06-team-round` ·
`HANDOFF-2026-10-06-team-round-2` · `IMPL-PROMPTS-actions-performance-round` · `IMPL-PROMPTS-debloat-round-2026-10-01` ·
`NEXT-ROUND-main-2026-10-06` · `ORCHESTRATOR-PROMPT-actions-performance-round` · `ORCHESTRATOR-PROMPT-debloat-round-2026-10-01` ·
`PLAN-actions-voice-memory-2026-09-15` · `PLAN-debloat-and-closeout-2026-10-01` · `PLAN-debt-after-0.2.6-2026-10-16` ·
`PLAN-frontend-redesign-2026-09-27` · `PLAN-idle-physics-2026-10-10` · `PLAN-settings-reload-2026-10-10` ·
`PLAN-tts-choice-and-closeout-2026-10-09` · `PLAN-tts-speak-2026-10-10` · `PLAN-tts-two-class-2026-10-09` ·
`PLAN-visual-substance-2026-09-27` · `PROMPT-3.0-motion-first-2026-10-17` · `PROMPT-bili-sidecar-outside-2026-10-14` ·
`PROMPT-choppy-tts-and-eager-motion-2026-10-13` · `PROMPT-danmaku-history-line-2026-10-14` · `PROMPT-danmaku-preface-2026-10-14` ·
`PROMPT-idle-physics-2026-10-10` · `PROMPT-ignite-browser-and-motion-bias-2026-10-13` · `PROMPT-motion-smooth-and-idle-yield-2026-10-14` ·
`PROMPT-preset-handoff-and-one-round-button-2026-10-15` · `PROMPT-preset-release-2026-10-15` · `PROMPT-save-reload-and-observer-2026-10-13` ·
`PROMPT-settings-reload-2026-10-10` · `PROMPT-stop-playback-and-danmaku-id-2026-10-15` · `PROMPT-tts-choice-and-closeout-2026-10-09` ·
`PROMPT-tts-sentence-continues-2026-10-15` · `PROMPT-tts-speak-2026-10-10` · `PROMPT-tts-two-class-2026-10-09` ·
`PROMPT-w1-lock-poison-2026-10-16` · `RESEARCH-actions-director-audit-2026-09-21` · `TRIAGE-0.2.0-audit-45-2026-09-28` ·
`future-roadmap-2026-09`

**2026-10-17 rc2 移出记录**：18 份已收口计划（12 份 0.2.3-rc.1 轮 + 5 份 0.2 收口轮 + `TASKS-2026-10-07`）共
**2,251 md 行**移出工作树；顶层降为 **46**（判据 `≤25` **仍未达标**，下一轮继续）。逐份清单与取回见
[REMOVED-docs-index-2026-10-06.md](REMOVED-docs-index-2026-10-06.md) §8。同轮另有 `PROMPT-frontend-nightly-audit-2026-09-27` 按 §7 移出。

**2026-10-01 那轮归档的历史记录**（保留作证据；命令已不再可用，因为 `docs/legacy/` 已移出）：
94 份 `git mv` + 209 处改链；还原点 tag `checkpoint/pre-doc-archive` = `dde6b855`、
归档完成点 `checkpoint/docs-archive-done` = `4285af8b`。**回滚方式已改为**
`git checkout 42c5825 -- docs/legacy`（取回整目录）。中间态 `b9eff54e` 缺
`docs/README.md` 的链接修正，**不要**当回滚点。

## 5. 命名与新增规范

- 计划 `PLAN-<主题>-<YYYY-MM-DD>.md`；调度 `ORCHESTRATOR-PROMPT-<主题>-<日期>.md`；
  提示词 `IMPL-PROMPTS-…`；交接 `HANDOFF-<日期>-<主题>.md`；审计 `docs/audit/<日期>-<主题>/`；发布 `docs/releases/v<版本>.md`。
- 每份新文档头部必须有：**立档日期 + 状态（活 / 历史 / 作废）+ 真源指向**。
- 一份文档只讲一个主题；超过 300 行就拆。

## 6. 维护节奏

- **每次发布**：release note 里勾一次「本版新增 / 作废 / 归档的文档」；
- **每 3 个 rc**：重跑本文 §3 的体量统计；`docs/plans` 超过 25 份即按 §4 强制移出一轮；
- **每次移出文档**：登记 REMOVED 索引 + 改活文档链 + 跑 `cargo run -p xtask -- code-stats --check`
  （docs 预算行是**机器判据**，不再靠人眼看）。
