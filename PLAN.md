# 开发计划

> 依据 [docs/design.md](docs/design.md) 拆解为可执行里程碑。原则：**内核优先**，TUI 先于 server，每个里程碑收尾时仓库可编译、可演示、全测试绿。

## 环境准备（M0 前置）

- [ ] **T0 安装 Rust 工具链**：rustup（winget 装 `Rustlang.Rustup` 或官网 rustup-init.exe），默认 `stable-x86_64-pc-windows-msvc`（需要 VS Build Tools 的「C++ 生成工具」工作负载；不想装 VS 就选 `x86_64-pc-windows-gnu`）。装完 `cargo --version` 可用。
- [ ] **T1 骨架冒烟**：`cargo check` 首次通过（验证 7 crate + bin 的 workspace 结构）。

## M0 — 骨架 + LLM 流式 + echo REPL（周末级）

目标：无 key 可演示（Mock），有 key 可真实流式。

- [ ] **M0-1 类型层**：`ChatRequest` / `ChatResponse` / `Message` / `StreamEvent`，`Provider` trait（`complete` + `stream`）。
- [ ] **M0-2 MockProvider**：脚本化确定性输出（按输入序列返回预置回复），作为默认 provider 与全部单测的假 LLM。
- [ ] **M0-3 OpenAI 兼容 Provider**：reqwest + eventsource-stream，SSE 增量解析（含半包/乱序分片）；`base_url` 可配，OpenAI/DeepSeek/本地 vLLM 通吃。Anthropic 协议随后补。
- [ ] **M0-4 重试与超时**：429/5xx 指数退避；流中断简单策略：报错上抛。
- [ ] **M0-5 CLI**：clap 子命令 `jojo chat`（REPL：读一行 → 流式打字机输出）；`--provider mock|openai`；key/base_url 走环境变量 + 可选配置文件。
- [ ] **M0-6 测试**：wiremock 回放 SSE 分片；MockProvider 确定性断言。
- [ ] **M0-7 tracing 接入**（`RUST_LOG` 控制）。

**验收**：`jojo chat --provider mock` 离线可用；配真实 key 后终端流式输出；`cargo test` 绿。

## M1 — ReAct 循环 + 工具 + 审批网关 + 基础 TUI（单 Agent 可用）

- [ ] **M1-1 Tool 体系**（jojo-kernel）：`Tool` trait（name / schema(schemars 派生) / permission / run）+ `ToolRegistry` 按角色过滤工具子集。
- [ ] **M1-2 微观 ReAct 状态机**：enum 显式状态（Thinking→Acting→Observing→Done），tokio mpsc 事件驱动；状态转移表全量驱动测试。
- [ ] **M1-3 ApprovalGateway**：Write/Exec 级调用默认进审批队列；审批器先做 CLI y/n，TUI 弹窗随后；glob 白名单自动放行（如 `workspace/**`）；`rm` 永不放行；全部决定写 audit log。
- [ ] **M1-4 jojo-tools**：read / write / patch / shell / search(ignore)；shell 结果截断 + 超时 + Windows 编码处理。
- [ ] **M1-5 jojo-tui 基础版**：会话流 + 工具调用卡片 + 审批弹窗（y/n/edit）；token 写 buffer、按帧节流渲染。
- [ ] **M1-6 提示词模板**：handlebars 渲染 system prompt（.hbs 随工具集变化）。

**验收**：TUI 中对话式解题——能读 workspace 文件、写文件（弹审批）、跑 shell（弹审批）。

## M2 — 内核成立：WorkflowEngine + ArtifactStore + 默认流水线 ★

- [ ] **M2-1 ArtifactStore**：`.jojo/assignments/<id>/` 目录协议（`assignment.json` / `artifacts/NN-name.md` / `audit.log`），版本化命名，纯文件无锁、重启无损。
- [ ] **M2-2 宏观 Phase 状态机**：Draft→Analyzing→Planning→Gathering→Generating→Reviewing→Revising→AwaitingApproval→Archived，enum+match 编译期拒绝非法转移；任意状态可暂停/恢复/人工接管。
- [ ] **M2-3 Workflow 定义解析**：YAML → 节点（role / tools / inputs / outputs / loop_to / max_revisions / approval）。注：serde_yaml 已停止维护，届时在 serde_yml / serde_norway / TOML 之间定夺。
- [ ] **M2-4 WorkflowEngine**：按定义调度「节点 = 角色 agent」（system prompt .hbs + 工具子集 + 验收器）；验收器 = schema 校验 + 内容检查，不合格自动重试并降温。
- [ ] **M2-5 默认流水线**：analyze → plan → gather → generate → review(loop≤2) → archive(human)。
- [ ] **M2-6 CLI**：`jojo run <file>`、`jojo resume <id>`、`jojo artifacts ls/show/diff`；归档前人工确认为固定终检节点。
- [ ] **M2-7 断点恢复测试**：进程 kill 后 `resume` 状态一致（状态即文件）。

**验收**：一条命令从 assignment.md 跑到 report 产出，中途人工确认，产物全部落盘、git 可 diff；进程被杀后 resume 无损。

## M3 — mastery 模块（差异化能力）

- [ ] **M3-1 概念抽取**：从作业工件抽取概念清单（专业名词保留，不用通俗说法替换）。
- [ ] **M3-2 费曼教练对话**：追问计数、挑错判定、「讲通」判定（结构化判定），对话全程进 ArtifactStore。
- [ ] **M3-3 概念卡**：md 卡片（定义 / 为什么重要 / 易错点 / 自测题）。
- [ ] **M3-4 掌握度报告**：讲清了什么 / 卡在哪 / 下次复习什么。
- [ ] **M3-5 CLI**：`jojo mastery start <assignment-id>`。
- [ ] **M3-6 导出**：md 优先；docx 用 docx-rs，不行外调 pandoc（放本里程碑最后）。

**验收**：一次完整费曼会话产出概念卡 + 掌握度报告，落进同一 ArtifactStore。

## M4（可选）— REST + Dashboard

- [ ] **M4-1 jojo-server**：axum，对齐 final-project 的 API 语义（workflow 状态查询、审批队列、工件读取），复用 ApprovalGateway 与 EventBus。
- [ ] **M4-2** 移植 final-project 的 React dashboard。
- [ ] **M4-3**（工件量大了再上）rusqlite 索引。

## 横切约定

- 每个里程碑收尾：`cargo fmt` + `cargo clippy -- -D warnings` + `cargo test` 全绿；README 状态更新；打 tag `m0` / `m1` / …。
- 测试策略：状态机用转移表驱动测试；LLM 一律 MockProvider，wiremock 只用于测协议解析。
- 风险预案（来自设计文档）：结构化输出不稳 → 节点验收器 + 降温重试；TUI 卡顿 → buffer + 帧率节流；Windows 终端 → 以 Windows Terminal 为目标并在 README 注明。

## 当前状态

- ✅ 2026-11-01 workspace 骨架初始化（7 crate + bin + 设计文档 + 本计划）。
- ⏭️ 下一步：T0 装工具链 → T1 `cargo check` → M0-1。
