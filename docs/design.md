# jojo-assignment-helper — 方案与描述

> "既能替你写作业，又能教你掌握作业"的 Rust Agent 内核。

## 项目描述

jojo-assignment-helper 是一个纯 Rust 实现的作业 Agent 内核（kernel-first：核心是库，CLI 只是第一个前端）。它把 [JojoCode](https://github.com/Zeppeli777/JojoCode)（仿 Claude Code 的 TS 编码 Agent）的内核重写为 Rust，并嫁接 [final-project](https://github.com/Zeppeli777/final-project)（多 Agent 作业编排中间件）的主题——workflow engine、状态机、审批网关、工件协议——最终形态是：

- **写作业**：一条命令跑完整作业流水线（需求分析 → 历史风格提炼 → 任务规划 → 资料整理 → 解答/代码生成 → 报告撰写 → 质量审核 → 自动修订），关键节点与归档前等待人工确认，全部产物以可 diff 的文件形式落盘。
- **掌握作业**：交完作业不是终点。内置费曼教练（你讲，它只挑错和追问，直到真讲通）与概念掌握（保留并讲透专业名词本身），产出掌握度报告与概念卡。

对应父项目的能力来源：

| 来源 | 拿走什么 | 在本项目变成 |
|---|---|---|
| JojoCode | LangGraph 图式 Agent、工具调用、Handlebars 提示词模板、Ink TUI | 显式状态机 ReAct 循环、`Tool` trait 注册表、`.hbs` 模板原样复用、ratatui TUI |
| final-project | Workflow Engine、State Machine、Approval Gateway、Artifact Protocol、多角色流水线、REST 语义 | WorkflowEngine、`Phase` 状态机、ApprovalGateway、ArtifactStore（沿用 `assignment.json`/`plan.json`/`report.docx` 结构）、可选 axum REST |
| 你自己的两个 ZCode 技能 | feynman-learning（费曼对话教练）、concept-mastery（专业名词保留讲透） | `jojo-mastery` 模块：费曼追问循环 + 概念卡 + 掌握度报告 |

## 总体架构

独立 GitHub 仓库，cargo workspace：

```text
jojo-assignment-helper/
├── Cargo.toml
├── crates/
│   ├── jojo-kernel/      # 核心库：两态状态机、ReAct 循环、ToolRegistry、
│   │                     #   WorkflowEngine、ApprovalGateway、ArtifactStore、EventBus
│   ├── jojo-llm/         # Provider trait + OpenAI/Anthropic 兼容客户端、SSE 流式、重试
│   ├── jojo-tools/       # 内置工具：fs 读/写/patch、shell、搜索(ignore)、web fetch、md/docx 导出
│   ├── jojo-workflow/    # 作业流水线：节点=角色 agent（prompt+工具子集+验收器），默认流水线 + YAML 自定义
│   ├── jojo-mastery/     # 费曼教练、概念卡、掌握度报告
│   ├── jojo-tui/         # ratatui 前端：会话视图 / 流程进度 / 审批弹窗 / 工件浏览器
│   └── jojo-server/      # （M4 可选）axum REST，兼容 final-project 的 API 语义，接 dashboard
└── src/                  # jojo 二进制入口
```

## 核心设计

### 1. 两态分离的状态机（缝合的心脏）

父项目的两层循环显式拆开，全部用 `enum` + `match` 表达，编译器强制穷尽所有转移：

- **宏观 Workflow 状态机**（来自 final-project）：作业生命周期
  `Draft → Analyzing → Planning → Gathering → Generating → Reviewing → Revising → AwaitingApproval → Archived`
- **微观 ReAct 循环**（来自 JojoCode/LangGraph）：每个节点内
  `Thinking → Acting(tool call) → Observing → … → Done`

事件驱动（`tokio::sync::mpsc`），任意状态可暂停/恢复/人工接管——这是"审批网关"能天然存在的结构前提。

### 2. ToolRegistry 与权限分级

```rust
#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn schema(&self) -> ToolSchema;          // schemars 从类型派生 JSON Schema
    fn permission(&self) -> Permission;      // ReadOnly | Write | Exec
    async fn run(&self, ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput>;
}
```

不同 workflow 节点（角色）只挂载工具子集：分析角色只读，生成角色可写工作区，执行角色可跑 shell。

### 3. ApprovalGateway（final-project 的灵魂节点）

`Write`/`Exec` 级工具调用默认进审批队列：TUI 弹窗 y/n/edit；支持 glob 白名单自动放行（如 `workspace/**` 可写、`rm` 永不放行）；所有审批决定进 audit log。归档前的人工确认是流水线的固定终检节点。

### 4. ArtifactStore（工件协议，纯文件、git 可 diff）

```text
.jojo/assignments/<id>/
├── assignment.json      # 原始需求
├── artifacts/
│   ├── 01-analysis.md   # 每个工件带版本号与产出节点
│   ├── 02-plan.json
│   ├── 03-draft.md
│   ├── 04-review.md
│   └── report.docx
└── audit.log
```

沿用 final-project 的 runtimefs 思路：状态即文件，重启无损，肉眼可查。

### 5. Workflow 定义（YAML）

```yaml
nodes:
  - { id: analyze,   role: analyst,   tools: [read, search], inputs: [assignment.json], outputs: [01-analysis.md] }
  - { id: plan,      role: planner,   inputs: [01-analysis.md], outputs: [02-plan.json] }
  - { id: generate,  role: solver,    tools: [read, write, shell], approval: per_call }
  - { id: review,    role: reviewer,  loop_to: generate, max_revisions: 2 }
  - { id: archive,   approval: human }   # 人工确认后归档
```

### 6. mastery 模块（差异化能力）

交作业后启动 mastery 工作流：概念抽取 → 费曼对话（追问计数、挑错、直到讲通）→ 概念卡（保留专业名词并讲透，不用通俗说法替换）→ 掌握度报告（讲清了什么 / 卡在哪 / 下次复习什么）。输出为 md 卡片，进同一个 ArtifactStore。

## 技术选型

| 用途 | 选型 | 备注 |
|---|---|---|
| 异步运行时 | tokio | 事件总线、节点并发、SSE |
| HTTP / SSE | reqwest + eventsource-stream | Provider trait 统一 OpenAI/Anthropic 协议 |
| 序列化 | serde / serde_json / schemars | JSON Schema 白拿 |
| 模板 | handlebars crate | JojoCode 的 `.hbs` 零改动迁移 |
| TUI | ratatui + crossterm | token 级写 buffer、按帧渲染 |
| 文件搜索 | ignore crate | ripgrep 的库形态 |
| 错误 / 日志 | thiserror + anyhow / tracing | |
| 索引（可选） | rusqlite | 工件多了再加，M2 前不需要 |
| docx 导出 | docx-rs，不行就外调 pandoc | Rust docx 生态偏弱，md 优先 |
| 测试 | MockProvider（确定性假 LLM）+ wiremock | 状态机转移可全量表驱动测试 |

## 里程碑

- **M0（周末级）**：workspace 骨架；jojo-llm 流式打通（Mock + 真实模型）；echo REPL。
- **M1**：ReAct 循环 + 3 个工具（read/write/shell）+ ApprovalGateway + 基础 TUI → 单 Agent 对话式解题可用。
- **M2**：WorkflowEngine + ArtifactStore + 默认作业流水线 → 一条命令跑完多角色流程，人工确认归档。**这是"内核"成立的里程碑。**
- **M3**：mastery 模块 + 掌握度报告/概念卡导出。
- **M4（可选）**：jojo-server（axum REST）+ 移植 final-project 的 React dashboard。

## 风险与对策

- LLM 结构化输出不稳 → 每节点带验收器（schema 校验 + 内容检查），不合格自动重试并降温。
- ratatui 流式刷新卡顿 → token 写入 buffer、按帧率节流渲染。
- Windows conhost 兼容 → 目标终端 Windows Terminal（Unicode/真彩），README 注明。
- 范围膨胀 → server/dashboard 压到 M4 之后；TUI 先行。
