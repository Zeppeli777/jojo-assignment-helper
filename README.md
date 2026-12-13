# jojo-assignment-helper

> 既能替你写作业，又能教你掌握作业的 Rust Agent 内核（kernel-first：核心是库，CLI/TUI 只是第一个前端）。

把 [JojoCode](https://github.com/Zeppeli777/JojoCode)（仿 Claude Code 的 TS 编码 Agent）的内核重写为 Rust，并嫁接 [final-project](https://github.com/Zeppeli777/final-project) 的主题——Workflow Engine、状态机、审批网关、工件协议。

- 设计方案：[docs/design.md](docs/design.md)
- 需求问卷（已回答）：[docs/questions.md](docs/questions.md) → 决策记录：[docs/decisions.md](docs/decisions.md)
- 开发计划：[PLAN.md](PLAN.md)

## English Summary

**jojo-assignment-helper** is a kernel-first, pure-Rust homework agent: the core is a set of
libraries (LLM provider abstraction with streaming, an explicit two-level state machine,
a tool registry with permission tiers, a workflow engine with human approval checkpoints,
and a file-based artifact protocol), and the CLI/TUI are just the first frontends.

- **Do the homework** — one command runs a multi-role pipeline (analyze → plan → gather →
  generate → review → archive) with human checkpoints, and every artifact lands on disk as
  git-diffable files.
- **Master the homework** — after submitting, a built-in Feynman coach quizzes you on the
  concepts (professional terms kept intact), producing concept cards and a mastery report.

Current status: **M2 complete — the kernel is alive** — everything from M0/M1 plus:

- a `Tool` trait with `schemars`-derived JSON Schemas, permission tiers
  (ReadOnly/Write/Exec) and a `ToolRegistry` that mounts tool subsets per role;
- an explicit ReAct state machine (Thinking→Acting→Observing→Done, transition table
  under test) driving provider → tools → approval → result feedback;
- an approval gateway (glob allowlist, never-allow list, `y/n/edit` approval, JSONL
  audit log) and built-in tools: read / write / patch / shell (Git Bash + PowerShell,
  UTF-8/UTF-16 decoding) / search (gitignore-aware) / web fetch;
- two frontends: `jojo chat --tools` (CLI approval) and `jojo tui` (ratatui: chat flow,
  tool cards, approval dialog, frame-throttled streaming);
- an `ArtifactStore` (`.jojo/assignments/<id>/` — state-as-files, versioned artifacts,
  atomic writes, git-diffable), a macro `Phase` state machine (Draft→…→Archived with an
  exhaustive transition table and BFS phase paths), a `WorkflowEngine` with node-level
  approval checkpoints (Q9), a goal mode that auto-advances everything except the final
  archive check, the built-in default pipeline (analyze → plan → gather → generate →
  review(loop≤2) → archive) and pluggable `SearchProvider`s (keyless DuckDuckGo /
  SearxNG / Wikipedia with automatic failover);
- CLI: `jojo run <assignment.md> [--goal]`, `jojo resume <id>` (resume after Ctrl+C or
  kill — state is files), `jojo artifacts ls|show|diff`;
- a mastery module (`jojo-mastery`): concept extraction (professional terms kept
  verbatim) → a Feynman coach that only points out errors and asks follow-ups
  (structured mastery judgment; follow-up cap configurable, default 5, 0 = unlimited)
  → concept cards → a mastery report — all artifacts land in the same store.

- computer-use (M4): screenshot / mouse_click / type_text / key_press / ui_read tools at a
  fourth `Gui` permission tier, a multimodal vision loop (screenshot → model decides →
  act → screenshot archived), a per-node GUI execution mode, and `jojo teach` — a
  hands-on mode where the agent demonstrates each step, you follow along, confirm, and
  move on; resumable progress and replay. Teaching screenshots are **visually annotated**:
  a red circle marks the target, a virtual cursor shows where the pointer goes, the
  operation trail is drawn as a numbered path, and each step gets a `NN-trajectory.png`
  overview — annotations scale automatically to the screenshot resolution
  (`--no-annotate` keeps raw screenshots).

See [PLAN.md](PLAN.md) for the roadmap (M5: optional REST + dashboard).

## 结构

cargo workspace：7 个库 crate + 2 个二进制（`jojo`、`jojo-gui`）。

| crate | 职责 |
|---|---|
| `jojo-kernel` | 两态状态机、ReAct 多轮循环（含上下文预算压缩）、ToolRegistry、ApprovalGateway、ArtifactStore、EventBus |
| `jojo-llm` | Provider trait + OpenAI 兼容客户端（含缓存/推理 token 用量解析、本地网关免 key）、SSE 流式、重试 |
| `jojo-tools` | 内置工具：fs 读/写/patch、shell（Git Bash/PowerShell）、搜索(ignore)、web fetch、web search、computer-use/教学 |
| `jojo-workflow` | 作业流水线：精简 3 步默认流水线（plan → solve → review/revise）+ `--fast` 单步直出 + YAML 自定义 |
| `jojo-mastery` | 费曼教练、单次批量概念卡、零 token 本地掌握度报告 |
| `jojo-tui` | ratatui 前端：流式会话 / 工具卡片 / 审批弹窗（y/a/n/e） / `/reset` |
| `jojo-app` | 前端共享层：Config（支持 `magpie` 预设与 `~/.jojo/config.toml`） / Provider / 审批通道 / Host |
| `jojo-gui` | 桌面端（egui/eframe）：会话流、工具卡片、审批弹窗、作业工件查看器 |
| `src/`（bin `jojo`） | CLI 二进制入口 |

## 快速开始

根目录自带 `jojo.toml`（默认直连本机 Magpie 网关 `http://127.0.0.1:3425/v1`，模型 `minimax-code/MiniMax-M3.1-Flash`，免 key 开箱即用；也可放全局 `~/.jojo/config.toml`）。

```bash
cargo run -p jojo-gui                   # 桌面 GUI（egui，和 CLI/TUI 共用同一个内核）

cargo run -- ask "读取 Cargo.toml 总结"   # 单次问答（默认启用工具 + 流式输出，用完即走）
cargo run -- ask -y "跑一下 cargo test"  # 自动放行非只读工具（危险黑名单仍硬拦）
cargo run -- chat                       # 多轮交互 REPL（默认启用工具 + 多轮记忆 + /reset）
cargo run -- chat --provider mock       # 离线 mock 演示，无需网关
cargo run -- chat --no-tools            # 纯对话模式（不挂载工具）
cargo run -- tui                        # ratatui 前端（会话流/工具卡片/审批弹窗）

# 作业流水线
cargo run -- run assignment.md          # 默认 3 步流水线（plan→solve→review，卡点人工确认）
cargo run -- run assignment.md --goal   # goal 模式：自动推进，仅终检确认
cargo run -- run assignment.md --fast --goal -y   # 极速单步直出 + 全自动确认
cargo run -- resume <id>                # 断点恢复（Ctrl+C / kill 后状态无损）
cargo run -- artifacts ls [id]          # 工件浏览（show/diff 同族）

# 掌握作业（概念抽取 → 费曼教练 → 单次批量概念卡 → 零 token 掌握度报告）
cargo run -- mastery start <id>

# 本地脱敏个人资料与凭证库（AES-256-GCM 加密存 ~/.jojo/vault.enc，不进项目 git）
cargo run -- vault init                           # 录入姓名/学号/学院/班级/邮箱（profile）
cargo run -- vault site add chaoxing              # 一键录入网站 URL/账号/无回显密码（secret）
cargo run -- vault ls                             # 查看可用 {{vault:<key>}} 占位符（不显示密码）
cargo run -- vault check                          # 检查加密库与系统凭据库主密钥状态

# 手把手教学（GUI，仅 Windows）
cargo run -- teach start <id> --steps-file steps.md   # agent 演示 → 你跟做 → 确认
cargo run -- teach start <id> --no-annotate           # 截图不加红圈/轨迹（只留原图）
cargo run -- teach replay <id>                        # 回放教学记录 + 截图
```

agent 模式默认挂载工具：read / write / patch / shell / search / web_fetch / web_search / vault_list。
危险操作（write/shell/gui）默认弹审批；涉及 `secret` 敏感变量注入时强制二次审批（绕过会话放行与白名单），审批与 `.jojo/audit.log` 及 LLM 上下文全程仅保留 `{{vault:<key>}}` 占位符，执行输出强制反向脱敏。CLI/TUI 支持 `y`（批准）/ `a`（本次会话放行此类工具）/ `n`（拒绝）/ `e`（编辑参数），或启动时传 `-y`/`--yes`（黑名单仍硬拦）。

配置优先级：CLI 参数 > 环境变量（`JOJO_*`）> `./jojo.toml` > `~/.jojo/config.toml` > 默认值。

| 环境变量 / 配置项 | 说明 |
|---|---|
| `JOJO_PROVIDER` / `provider` | `mock`（无配置时默认）、`magpie`（本机网关预设）或 `openai` |
| `JOJO_MODEL` / `model` | 模型名（`magpie` 默认 `minimax-code/MiniMax-M3.1-Flash`；`openai` 默认 `gpt-4o-mini`） |
| `JOJO_BASE_URL` / `base_url` | 如 `http://127.0.0.1:3425/v1`（配置后若未设 `provider` 将自动推断为 `openai`） |
| `JOJO_API_KEY` / `api_key` | API key（远程 `openai` 必需；`magpie` 与本机地址可省略） |
| `JOJO_AUTO_APPROVE` / `auto_approve` | 自动放行开关（等同 `-y`/`--yes`，黑名单仍硬拦） |
| `JOJO_GIT_BASH` | 指定 Windows 下 Git Bash 路径（默认自动探测避开 WSL `System32\bash.exe`） |
| `JOJO_SYSTEM` / `system` | system prompt |
| `JOJO_SHELL_BACKEND` / `shell_backend` | shell 工具后端：`git-bash`（默认）或 `powershell` |
| `JOJO_WORKFLOW` / `workflow` | 自定义 workflow YAML 路径（缺省内置默认流水线） |
| `JOJO_DISCLAIMER` / `disclaimer` | 生成声明开关（Q5，默认关） |
| `JOJO_MASTERY_MAX_FOLLOWUPS` / `max_followups` | 费曼追问上限（S4：默认 5，0 = 不限） |

REPL 内命令：`/help` `/reset` `/usage` `/exit`（或 Ctrl+D）。界面常显本会话 token 累计用量。
日志走 `RUST_LOG`（默认 `info`，`RUST_LOG=debug` 看请求细节）。

## 状态

- 2026-11-03：**M2 完成（内核成立 ★）**——ArtifactStore + Phase 状态机 + WorkflowEngine（节点卡点/goal 模式）+ 默认流水线 + SearchProvider + CLI run/resume/artifacts + 发布 workflow；185 测试全绿。
- 2026-11-04：**M3 完成（M3-6 可选未做）**——概念抽取 + 费曼教练（结构化判定/追问上限可配）+ 概念卡 + 掌握度报告 + `jojo mastery start`；208 测试全绿。
- 2026-11-04：**M4 完成**——computer-use（xcap/enigo/UIA，Gui 权限级）+ 多模态视觉回路 + 教学可视化标注（红圈/虚拟光标/轨迹/序号）+ 节点 GUI 模式 + `jojo teach` 教学与回放；303 测试全绿。
- 2026-11-04：**GUI 起步（M6-G0/G1）**——抽出 `jojo-app` 前端共享层（CLI/TUI 已接入，装配只写一份），新增 egui 桌面端 `jojo-gui`（会话流/工具卡片/审批弹窗/作业列表 + 自截图验收）。
- 2026-11-03：**M1 完成**（M1-7 可选未做）——Tool 体系 + ReAct 状态机 + 审批网关 + 六件套工具 + handlebars 提示词 + TUI；CLI `chat --tools` / `tui` 两个前端。
- 2026-11-03：**M0 完成**（类型层 + MockProvider + OpenAI 兼容流式 + 重试 + chat REPL + 单测/集成测试 + CI 基线）。
- 2026-11-01：workspace 骨架初始化完成（零第三方依赖），待安装 Rust 工具链后 `cargo check` 验证。
- 需求问卷 14 题已回答并落定（见 docs/decisions.md）：理工科作业为主，新增 computer-use 工具与「手把手教学」模式（M4），审批采用节点卡点 + goal 模式。
- 当前进度与下一步：见 [PLAN.md](PLAN.md)。

## 终端要求

TUI 以 Windows Terminal 为目标（Unicode / 真彩）；老 conhost 不保证效果。
