# jojo-assignment-helper

> 既能替你写作业，又能教你掌握作业的 Rust Agent 内核（kernel-first：核心是库，CLI/TUI 只是第一个前端）。

把 [JojoCode](https://github.com/Zeppeli777/JojoCode)（仿 Claude Code 的 TS 编码 Agent）的内核重写为 Rust，并嫁接 [final-project](https://github.com/Zeppeli777/final-project) 的主题——Workflow Engine、状态机、审批网关、工件协议。

- 设计方案：[docs/design.md](docs/design.md)
- 需求问卷（已回答）：[docs/questions.md](docs/questions.md) → 决策记录：[docs/decisions.md](docs/decisions.md)
- 开发计划：[PLAN.md](PLAN.md)

## 结构

cargo workspace：7 个库 crate + 1 个二进制。

| crate | 职责 |
|---|---|
| `jojo-kernel` | 两态状态机、ReAct 循环、ToolRegistry、WorkflowEngine、ApprovalGateway、ArtifactStore、EventBus |
| `jojo-llm` | Provider trait + OpenAI/Anthropic 兼容客户端、SSE 流式、重试 |
| `jojo-tools` | 内置工具：fs 读/写/patch、shell、搜索(ignore)、web fetch、md/docx 导出 |
| `jojo-workflow` | 作业流水线：节点=角色 agent（prompt+工具子集+验收器），默认流水线 + YAML 自定义 |
| `jojo-mastery` | 费曼教练、概念卡、掌握度报告 |
| `jojo-tui` | ratatui 前端：会话视图 / 流程进度 / 审批弹窗 / 工件浏览器 |
| `jojo-server` | （M4 可选）axum REST，兼容 final-project 的 API 语义 |
| `src/`（bin `jojo`） | 二进制入口 |

## 状态

- 2026-11-01：workspace 骨架初始化完成（零第三方依赖），待安装 Rust 工具链后 `cargo check` 验证。
- 需求问卷 14 题已回答并落定（见 docs/decisions.md）：理工科作业为主，新增 computer-use 工具与「手把手教学」模式（M4），审批采用节点卡点 + goal 模式。
- 当前进度与下一步：见 [PLAN.md](PLAN.md)。

## 终端要求

TUI 以 Windows Terminal 为目标（Unicode / 真彩）；老 conhost 不保证效果。
