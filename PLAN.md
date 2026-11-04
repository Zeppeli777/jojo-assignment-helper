# 开发计划

> 依据 [docs/design.md](docs/design.md) 拆解；需求裁定见 [docs/decisions.md](docs/decisions.md)（依据 [questions.md](docs/questions.md) 的回答落定）。
> 原则：**内核优先**，**工具优先**（Q1：能用成熟库就不手写），TUI 先于 server，开源工程化贯穿（Q2），每个里程碑收尾时仓库可编译、可演示、全测试绿。

## 环境准备（M0 前置）

- [x] **T0 安装 Rust 工具链**：rustup（winget 装 `Rustlang.Rustup` 或官网 rustup-init.exe），默认 `stable-x86_64-pc-windows-msvc`（需要 VS Build Tools 的「C++ 生成工具」工作负载；不想装 VS 就选 `x86_64-pc-windows-gnu`）。装完 `cargo --version` 可用。
- [x] **T1 骨架冒烟**：`cargo check` 首次通过（验证 7 crate + bin 的 workspace 结构）。

## M0 — 骨架 + LLM 流式 + echo REPL（周末级）

目标：无 key 可演示（Mock），有 key 可真实流式。

- [x] **M0-1 类型层**：`ChatRequest` / `ChatResponse` / `Message` / `StreamEvent`，`Provider` trait（`complete` + `stream`）——抽象从第一天按多协议设计（Q6）。
- [x] **M0-2 MockProvider**：脚本化确定性输出（按输入序列返回预置回复），作为默认 provider 与全部单测的假 LLM。
- [x] **M0-3 OpenAI 兼容 Provider**：reqwest + eventsource-stream，SSE 增量解析（含半包/乱序分片）；`base_url` 可配，OpenAI/DeepSeek/本地 vLLM 通吃（Q6：Anthropic 后续另做，trait 已抽象）。
- [x] **M0-4 重试与超时**：429/5xx 指数退避；流中断简单策略：报错上抛。
- [x] **M0-5 CLI**：clap 子命令 `jojo chat`（REPL：读一行 → 流式打字机输出）；`--provider mock|openai`；key/base_url 走环境变量 + 配置文件；界面常显本会话 token 累计用量，用户自行决定何时终止（Q7，不做熔断）。
- [x] **M0-6 测试**：wiremock 回放 SSE 分片（半包/乱序）；MockProvider 确定性断言。
- [x] **M0-7 tracing 接入**（`RUST_LOG` 控制）。
- [x] **M0-8 开源基线**（Q2）：LICENSE（MIT，已落文件）+ GitHub Actions CI（fmt / clippy / test，windows + ubuntu 矩阵）+ README 英文摘要段。

**验收**：`jojo chat --provider mock` 离线可用；配真实 key 后终端流式输出；CI 绿；`cargo test` 全绿。

## M1 — ReAct 循环 + 工具 + 基础 TUI（单 Agent 可用）

- [x] **M1-1 Tool 体系**（jojo-kernel）：`Tool` trait（name / schema(schemars 派生) / permission / run）+ `ToolRegistry` 按角色过滤工具子集。
- [x] **M1-2 微观 ReAct 状态机**：enum 显式状态（Thinking→Acting→Observing→Done），tokio broadcast 事件驱动；状态转移表全量驱动测试。
- [x] **M1-3 审批网关（M1 版）**：危险操作弹窗（CLI y/n/e 先行，TUI 弹窗随后）+ glob 白名单自动放行 + 「永不放行」清单（rm 等，硬拦压过白名单）+ 全部决定写 audit log（JSONL）。**节点级卡点在 M2 落地（Q9）**。
- [x] **M1-4 jojo-tools**：read / write / patch / **shell（Git Bash + PowerShell 双实现、配置切换、默认 Git Bash，S3）** / search(ignore) / **web fetch（Q8）**；shell 输出按 UTF-8 读取、工具层转码（UTF-16LE 探测）；结果截断 + 超时 kill。
- [x] **M1-5 jojo-tui 基础版**：会话流 + 工具调用卡片 + 审批弹窗（y/n/edit，Edit 携带编辑后参数）；token 写 buffer、33ms 帧节流渲染；Esc 取消、Ctrl+C 退出。
- [x] **M1-6 提示词模板**：handlebars 渲染 system prompt（默认模板内嵌，.hbs 可覆盖；strict 模式缺字段报错）。
- [ ] **M1-7（可选，随时可插）AnthropicProvider**（Q6）——本轮未做；trait 已按多协议抽象，随时可插。

**验收**：TUI 中对话式解题——读 workspace 文件、写文件、跑 shell、抓 URL；危险操作有拦截、有留痕。

## M2 — 内核成立：WorkflowEngine + ArtifactStore + 默认流水线 ★

- [x] **M2-1 ArtifactStore**：`.jojo/assignments/<id>/` 目录协议（`assignment.json` / `artifacts/NN-name[.vN].ext` / `audit.log`），版本化命名，纯文件无锁、原子写（tmp+rename）、重启无损；`.jojo/` 进 git、可 diff（S2）；`init` 拒绝覆盖已存在作业。
- [x] **M2-2 宏观 Phase 状态机**：Draft→Analyzing→Planning→Gathering→Generating→Reviewing→Revising→AwaitingApproval→Archived，enum+match 编译期拒绝非法转移（转移表全量测试）；`path_to` BFS 让自定义流水线可跳阶段；`paused`/`cursor` 落 assignment.json，任意状态可暂停/恢复/人工接管。
- [x] **M2-3 Workflow 定义解析**：serde_yml（serde_yaml 的社区维护分支，API 兼容——选型落定）→ 节点（role / tools / inputs / outputs / loop_to / max_revisions / **checkpoint** / phase / output_ext / prompt）。
- [x] **M2-4 WorkflowEngine + 节点卡点审批（Q9）**：YAML 标记 `checkpoint` 的节点完成后等人工确认（默认卡在 plan 后 / review 后 / 归档前）；**goal 模式**（`--goal`）自动推进全部节点，仅保留归档终检；「永不放行」清单在任何模式下硬拦；reviewer 的 `loop_to` = 修订循环体（打回才进、通过即跳过），`max_revisions` 用尽则退出循环；节点执行次数硬上限防自定义定义打乒乓。
- [x] **M2-5 默认流水线**：analyze → plan → gather → generate → review(loop≤2) → revise → archive(human)，内嵌 YAML + handlebars 角色提示词。gather = 本地资料 + 本地搜索 + web fetch + **可插拔 `SearchProvider`**（免 key 源 DuckDuckGo / SearxNG / Wikipedia 已内置，`MultiSearchProvider` 失败自动切换 + 可选跨源合并；keyed 源 Tavily/Serper 有 key 再接）。产出定位**直接可交**（Q5）：reviewer 提示词含提交就绪检查（格式/完整性/引用）与 VERDICT 协议；生成声明为配置项（`disclaimer`，默认关）。
- [x] **M2-6 CLI**：`jojo run <file> [--goal] [--workflow wf.yml]`、`jojo resume <id>`、`jojo artifacts ls/show/diff`；归档确认 = 工件清单 + 头部摘要 + diff 入口，y/N（S1）；不做预算熔断，随时 Ctrl+C、状态落盘可 resume（Q7）。
- [x] **M2-7 断点恢复测试**：`kill_mid_run_then_resume_from_disk`——run 到一半 abort（模拟 kill -9），从磁盘重开 store 验证游标/阶段/工件自洽，再恢复续跑至归档。
- [x] **M2-8 发布**（Q2）：tag 触发 release workflow（测试门禁 → release 构建 → tar.gz → softprops/action-gh-release），Windows/Linux 双平台二进制。

**验收**：一条命令从 assignment.md 跑到**可直接提交**的 report；卡点人工确认；产物全部落盘、git 可 diff；进程被杀后 resume 无损。

## M3 — mastery 模块（概念掌握）

- [x] **M3-1 概念抽取**：从作业工件抽取概念清单（专业名词原样保留，不用通俗说法替换——提示词硬性要求 + 解析器去重/保连字符名字）。
- [x] **M3-2 费曼教练对话**：你讲、它只挑错和追问；「讲通」= LLM 结构化判定（【点评】【要点覆盖】【追问】+ `JUDGMENT: MASTERED|GAPS` 协议，S5）；追问上限用户可配、可关闭（S4：默认 5，`0 = 不限`），到顶强制出报告并标注未讲透概念；对话全程进 ArtifactStore（每轮重写 transcript 工件，崩溃无损）。
- [x] **M3-3 概念卡**：md 卡片（定义 / 为什么重要 / 易错点 / 自测题），每概念一张工件；「卡住」概念的卡片会把费曼缺口喂给生成提示词。
- [x] **M3-4 掌握度报告**：讲清了什么 / 卡在哪 / 下次复习什么，落 `mastery-report` 工件。
- [x] **M3-5 CLI**：`jojo mastery start <assignment-id> [--max-followups N] [--reextract]`；上限优先级 CLI > env > jojo.toml > 默认 5。
- [ ] **M3-6 导出**：md 优先（已全程 md）；docx 用 docx-rs、不行外调 pandoc——**可选后置，本轮未做**（Q4：md 一等公民）。

**验收**：一次完整费曼会话产出概念卡 + 掌握度报告，落进同一 ArtifactStore。

## M4 — 实验与 GUI：computer-use + 手把手教学（Q3 新增，差异化大件）

- [x] **M4-1 computer-use 工具集**：截图捕获（xcap）、键鼠注入（enigo）、Windows UI Automation 读控件（uiautomation）；新增 **GUI** 权限级（`Permission::Gui`，与 ReadOnly/Write/Exec 并列）挂进 ToolRegistry；**后端全部 trait 化**（`ScreenCapture`/`InputBackend`/`UiReader`），测试走录制回放替身、绝不碰真实桌面。
- [x] **M4-2 视觉回路**：截图 → 多模态模型决策下一步（`Message::images` + OpenAI `image_url` parts，遗留③落地）；动作 JSON 协议（click/type/key/wait/done）；每步截图落盘 `artifacts/screenshots/NN-step.png` 形成操作过程记录；**教学可视化标注**（红圈标目标 / 虚拟光标十字准星 / 青色操作轨迹 / 黄色步骤序号 / 箭头，按截图分辨率自适应缩放，1080p 上不糊）；解析失败也留证（截图 + 模型原始回复）。`max_steps` 硬上限防跑飞。
- [x] **M4-3 实验操作执行**：节点 `gui: true` 即 GUI 执行模式——额外挂载 computer-use 工具，截图自动落 store。
- [x] **M4-4 手把手教学模式 `jojo teach start <id>`**：与代做分开的交互模式——agent 分步演示（视觉回路自主操作 + 每步**标注版截图**：红圈圈出要点的地方、虚拟光标、箭头指引）→ 用户跟做 → 用户确认校验 → 下一步；步骤来源 CLI `--steps-file` 或 plan/analysis 工件；`--no-annotate` 可只留原图；产出教学记录工件。
- [x] **M4-5 教学进度与回放**：`teach-progress.json` 断点续教（随时中断）；每步额外产出 `NN-trajectory.png`（**全程操作轨迹图**：历史落点连成路径 + 序号），与标注版截图一起构成可视化回放材料；`jojo teach replay <id>` 打印教学记录 + 截图清单。

**验收**：在目标实验软件上完成一次真实流程——goal 式全自动跑通并留证；teach 模式带用户一步步做完并产出教学记录。

## M5（可选）— REST + Dashboard

- [ ] **M5-1 jojo-server**：axum，对齐 final-project 的 API 语义（workflow 状态查询、审批队列、工件读取），复用 ApprovalGateway 与 EventBus。
- [ ] **M5-2** 移植 final-project 的 React dashboard。
- [ ] **M5-3**（工件量大了再上）rusqlite 索引。

## M6 — GUI 桌面端（egui，2026-11-04 新增）

> 目标：内核只留一份，前端可插拔——CLI / TUI / GUI 都是薄壳。参考 Codex 的分层思路，
> 但本轮走**进程内**（IPC 留到 M5 的 REST/WS）。

- [x] **G0 前端共享层 `jojo-app`**：`Config`（迁出 src/config.rs）、`build_provider`、
  `ChannelApprover`（审批通道，TUI/GUI 共用）、`Host`（chat agent / workflow 引擎 /
  教学会话 / 费曼会话的统一装配）。CLI 与 TUI 已改为调用它，装配逻辑不再重复。
- [x] **G1 GUI 骨架（egui/eframe 0.37）**：`jojo-gui` crate；后台 tokio runtime +
  命令/事件通道 + 帧驱动；会话面板（流式 token、工具卡片）、审批弹窗（批准/拒绝/
  编辑参数）、作业列表、设置面板、CJK 字体加载；`JOJO_GUI_SHOT` 自截图钩子做视觉验收。
- [ ] **G2 教学面板**：步骤列表 + 标注截图大图 + 轨迹图 + 「我做好了」+ 进度（GUI 最大价值点）。
- [ ] **G3 作业面板**：作业详情、节点进度、工件浏览（md 渲染 / diff）、run/resume + 卡点确认。
- [ ] **G4 mastery 面板**：教练对话、概念卡、掌握度报告。
- [ ] **G5（可选）**：Host 事件序列化走 WebSocket，供 M5 的 web dashboard 复用。

## 横切约定

- **工具优先（Q1）**：能用成熟库就不手写；手写仅限本身就是产品差异化的业务逻辑（状态机协议、审批卡点、工件协议、验收器）。
- 里程碑收尾：`cargo fmt` + `cargo clippy -- -D warnings` + `cargo test` 全绿；README 状态更新；打 tag `m0` / `m1` / …。
- 开源工程化（Q2）：CI 常绿是合入前提；M2 起每次 tag 出二进制。
- 测试策略：状态机用转移表驱动测试；LLM 一律 MockProvider，wiremock 只测协议解析；computer-use 工具用录制回放测。
- 风险预案：结构化输出不稳 → 节点验收器 + 降温重试；TUI 卡顿 → buffer + 帧率节流；**computer-use 生态（Rust 侧 enigo / xcap / UIA）不成熟 → Windows 优先，视觉判定依赖多模态端点（已确认支持；无多模态环境降级文字步骤版）**；**免 key 搜索源 best-effort（页面结构变动会挂）→ keyed 源接口常备**；Windows 终端 → 以 Windows Terminal 为目标并在 README 注明。

## 当前状态

- ✅ 2026-11-04 **M4 完成（差异化大件）**：computer-use 工具集（xcap/enigo/UIA，Gui 第四权限级，后端 trait 化 + 录制回放测试）+ 多模态视觉回路（截图→决策→执行→留证）+ **教学可视化标注**（红圈/虚拟光标/操作轨迹/序号，自适应分辨率）+ 节点 GUI 执行模式 + `jojo teach` 手把手教学（标注版截图 + 轨迹图）与回放；**303 个测试全绿**。
- ✅ 2026-11-04 **M3 完成（M3-6 可选未做）**：概念抽取（专业名词保留）+ 费曼教练（S5 结构化判定 / S4 追问上限可配可关 / 全程落盘）+ 概念卡 + 掌握度报告 + `jojo mastery start` CLI；**208 个测试全绿**。
- ✅ 2026-11-03 **M2 完成（内核成立 ★）**：ArtifactStore（纯文件工件协议、状态即文件）+ 宏观 Phase 状态机（BFS path_to 支持跳阶段）+ WorkflowEngine（节点卡点 Q9 + goal 模式 + review 循环）+ 默认流水线七节点 + SearchProvider 三免 key 源 + CLI run/resume/artifacts（断点恢复、kill 后续跑）+ tag 发布 workflow。**185 个测试全绿**，fmt/clippy 干净。
- ✅ 2026-11-03 **M1 完成**（M1-7 可选未做）：Tool 体系 + 微观 ReAct 状态机（转移表全量测试）+ 审批网关（glob 白名单/永不放行/audit log）+ jojo-tools 六件套（shell 双后端、UTF-8/UTF-16 转码、截断超时）+ handlebars 提示词 + jojo-tui（会话流/工具卡片/审批弹窗 y/n/edit、帧节流）；CLI `jojo chat --tools`（CLI y/n/e）与 `jojo tui` 两个前端就位。
- ✅ 2026-11-03 **M0 完成**：T0/T1 通过；jojo-llm 类型层 + MockProvider + OpenAI 兼容流式 + 429/5xx 退避重试 + `jojo chat` REPL（mock 离线可演示）+ tracing + CI 基线。
- ✅ 2026-11-01 workspace 骨架初始化；需求问卷 14 题全部回答完毕（[decisions.md](docs/decisions.md)）；遗留小项清零（MIT / 免费搜索链 / 多模态可用）。
- ✅ 2026-11-04 **M6-G0/G1 完成**：抽出 `jojo-app` 共享前端层（CLI/TUI 已接入），新增 `jojo-gui` 桌面端骨架（egui 0.37：会话流 + 工具卡片 + 审批弹窗 + 作业列表 + CJK 字体 + 自截图验收钩子）。
- ⏭️ 下一步：M6-G2 教学面板（截图墙/轨迹/进度）→ G3 作业面板 → G4 mastery；或 M5（可选）REST + Dashboard（axum，对齐 final-project API 语义，移植 React dashboard；工件量大了再上 rusqlite 索引）；可选补齐 M1-7 AnthropicProvider / M3-6 docx 导出。
