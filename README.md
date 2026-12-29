# jojo-assignment-helper

> 既能替你写作业，又能教你掌握作业的 Rust Agent 内核。CLI、TUI 和桌面端共用同一套库。

把 [JojoCode](https://github.com/Zeppeli777/JojoCode)（仿 Claude Code 的 TS 编码 Agent）的内核重写为 Rust，并嫁接 [final-project](https://github.com/Zeppeli777/final-project) 的主题——Workflow Engine、状态机、审批网关、工件协议。

- 设计方案：[docs/design.md](docs/design.md)
- 需求问卷（已回答）：[docs/questions.md](docs/questions.md) → 决策记录：[docs/decisions.md](docs/decisions.md)
- 开发计划：[PLAN.md](PLAN.md)

## English Summary

**jojo-assignment-helper** is a Rust homework agent with a shared kernel. The CLI,
ratatui TUI and GPUI desktop app use the same provider, tool approval and artifact
infrastructure. The desktop app runs in process and requires no server.

- **Workflow** — plan, solve and review an assignment, with one optional revision
  and re-review. Inspect Markdown or compare any two saved versions before approving.
  A declined checkpoint stays on disk. Resuming asks for a new decision without
  repeating the completed node.
- **Teaching** — follow a saved lesson step by step. Zoom in on annotated frames,
  switch to a numbered trajectory, replay the history and confirm your progress.
  Desktop playback does not capture or control the operating system.
- **Mastery** — explain concepts to a streaming Feynman coach, then review concept
  cards, the transcript and a locally generated progress report.
- **Offline verification** — set `JOJO_GUI_SHOT` to an output directory. A scripted
  `MockProvider` and a temporary `ArtifactStore` drive 16 views, including empty states.
  HTTP tests for OpenAI-compatible and Anthropic Messages providers use local fixtures.

See [PLAN.md](PLAN.md) for milestones and [docs/design.md](docs/design.md) for the architecture.

## 结构

cargo workspace：7 个库 crate + 2 个二进制（`jojo`、`jojo-gui`）。

| crate | 职责 |
|---|---|
| `jojo-kernel` | 两态状态机、ReAct 多轮循环（含上下文预算压缩）、ToolRegistry、ApprovalGateway、ArtifactStore、EventBus |
| `jojo-llm` | `Provider`、脚本化 `MockProvider`、OpenAI 兼容协议、Anthropic Messages、SSE 分片、用量统计与重试 |
| `jojo-tools` | 内置工具：fs 读/写/patch、shell（Git Bash/PowerShell）、搜索(ignore)、web fetch、web search、computer-use/教学 |
| `jojo-workflow` | 作业流水线：精简 3 步默认流水线（plan → solve → review/revise）+ `--fast` 单步直出 + YAML 自定义 |
| `jojo-mastery` | 费曼教练、单次批量概念卡、零 token 本地掌握度报告 |
| `jojo-tui` | ratatui 前端：流式会话 / 工具卡片 / 审批弹窗（y/a/n/e） / `/reset` |
| `jojo-app` | 配置、模型与审批装配，`Host` 只读快照、会话和作业命令/事件、逐行 Diff 与教练状态 |
| `jojo-gui` | GPUI（`gpui 0.2.2` + `gpui-component 0.5.1`）桌面端，会话、跟做教学、作业流水线、概念掌握、设置和离线自截图 |
| `src/`（bin `jojo`） | CLI 二进制入口 |

## 快速开始

根目录自带 `jojo.toml`（默认直连本机 Magpie 网关 `http://127.0.0.1:3425/v1`，模型 `minimax-code/MiniMax-M3.1-Flash`，免 key 开箱即用；也可放全局 `~/.jojo/config.toml`）。

```bash
cargo run -p jojo-gui                   # 桌面 GUI（GPUI，和 CLI/TUI 共用同一个内核）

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
cargo run -- resume <id>                # 重开待批卡点，自动识别已记录的 --fast 作业
cargo run -- resume <id> --workflow wf.yml  # 自定义流水线使用原始定义
cargo run -- artifacts ls [id]          # 工件浏览（show/diff 同族）

# 掌握作业（概念抽取 → 费曼教练 → 单次批量概念卡 → 零 token 掌握度报告）
cargo run -- mastery start <id>

# 本地脱敏个人资料与凭证库（AES-256-GCM 加密存 ~/.jojo/vault.enc，不进项目 git）
cargo run -- vault init                           # 录入姓名/学号/学院/班级/邮箱（profile）
cargo run -- vault site add chaoxing              # 一键录入网站 URL/账号/无回显密码（secret）
cargo run -- vault ls                             # 查看可用 {{vault:<key>}} 占位符（不显示密码）
cargo run -- vault check                          # 检查加密库与系统凭据库主密钥状态

# CLI 手把手教学（Windows 的 start 会操作真实桌面，离线验收只用 replay 或下文的自截图）
cargo run -- teach start <id> --steps-file steps.md   # agent 演示 → 你跟做 → 确认
cargo run -- teach start <id> --no-annotate           # 截图不加红圈/轨迹（只留原图）
cargo run -- teach replay <id>                        # 回放教学记录 + 截图
```

agent 模式默认挂载工具：read / write / patch / shell / search / web_fetch / web_search / vault_list。
危险操作（write/shell/gui）默认弹审批；涉及 `secret` 敏感变量注入时强制二次审批（绕过会话放行与白名单），审批与 `.jojo/audit.log` 及 LLM 上下文全程仅保留 `{{vault:<key>}}` 占位符，执行输出强制反向脱敏。CLI/TUI 支持 `y`（批准）/ `a`（本次会话放行此类工具）/ `n`（拒绝）/ `e`（编辑参数），或启动时传 `-y`/`--yes`（黑名单仍硬拦）。

## M6 桌面端与离线验收

`cargo run -p jojo-gui` 从当前目录的 `.jojo/assignments/` 读取作业。常规启动按配置选择模型。单独选择 `mock` 时模型默认回显，下面的自截图模式另有预置的多轮教学和审批数据。

| 面板 | 使用方式 |
|---|---|
| 跟做教学 | 选择步骤，切换标注截图、操作轨迹或历史回放。图片等比适应，可缩放到 50%～400%。没有图片时仍能跟着文字操作。只有当前待完成步骤可以点「我做好了」，进度会写回作业。 |
| 作业流水线 | 新建并运行作业，或选择已有作业继续。查看节点阶段、原始要求、各版本 Markdown 和原文。版本 Diff 可换两端版本、只看改动。卡点可批准、拒绝并暂停或查看相关差异。 |
| 概念掌握 | 逐个讲解概念，用 Ctrl+Enter 发送。追问逐段显示，可提前总结。选择概念查看相应卡片，掌握度报告由本地判定记录汇总。 |
| 会话与设置 | 查看流式消息、工具输出和独立的工具审批，切换明暗主题，查看当前模型和工作区配置。 |

默认流水线执行 `plan → solve → review`，需要时进入一次 `revise → review`。普通模式在规划和审核后确认，`goal` 只保留终检。拒绝或关闭窗口会保留待批卡点。恢复时重新呈交工件，无需重复执行已完成的节点。旧版暂停作业通过阶段、游标和工件找回卡点。自定义流程应沿用原 YAML，重排或增删节点后会阻止误续跑。审批期间改写节点产物或其输入工件会使这次批准失效。桌面端始终人工确认卡点，并拒绝执行带 `gui: true` 的工作流。

### 复现桌面截图

在已安装依赖的 Windows 开发环境下，可用以下命令在子进程中导出两套截图。每次启动都会创建临时工作区，使用脚本化 `MockProvider` 跑出修订稿、卡点和费曼对话。示例信号分析仪在应用内以纯 Rust `RgbaImage` 绘制，钩子通过 Windows `PrintWindow(PW_RENDERFULLCONTENT)` 仅捕获本窗口客户端区域，不读取个人作业、配置文件或凭据库，不操作真实桌面。保存完毕后窗口自动关闭。

```powershell
cargo build --offline -p jojo-gui
cmd /d /c "set JOJO_GUI_SHOT=target\m6-shots&& set JOJO_GUI_THEME=light&& set JOJO_GUI_SHOT_SIZE=1180x780&& target\debug\jojo-gui.exe"
cmd /d /c "set JOJO_GUI_SHOT=target\m6-compact&& set JOJO_GUI_THEME=dark&& set JOJO_GUI_SHOT_SIZE=760x480&& target\debug\jojo-gui.exe"
```

- `JOJO_GUI_SHOT` 指向目录时每套导出 16 张 PNG。指向单个 `.png` 文件时默认拍摄 `chat`。用 `JOJO_GUI_SHOT_PANEL` 可指定下表中的单个场景。
- `JOJO_GUI_SHOT_SIZE` 使用逻辑尺寸，实际像素随系统缩放变化。`JOJO_GUI_SHOT_FRAMES` 指定业务就绪后等待的帧数，默认 6 帧，最少 2 帧。

| 范围 | 场景文件名（不含扩展名） |
|---|---|
| 会话 | `chat`、`chat-empty` |
| 教学 | `teach`、`teach-zoom`、`teach-trajectory`、`teach-history`、`teach-empty` |
| 流水线 | `workflow`、`workflow-preview`、`workflow-new`、`workflow-empty` |
| 概念掌握 | `mastery`、`mastery-card`、`mastery-report`、`mastery-empty` |
| 设置 | `settings` |

### 工作区门禁

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## 配置

配置优先级：CLI 参数 > 环境变量（`JOJO_*`）> `./jojo.toml` > `~/.jojo/config.toml` > 默认值。

| 环境变量 / 配置项 | 说明 |
|---|---|
| `JOJO_PROVIDER` / `provider` | `mock`（无配置时默认）、`magpie`（本机网关预设）、`openai` 或 `anthropic` |
| `JOJO_MODEL` / `model` | 模型名（`magpie` 默认 `minimax-code/MiniMax-M3.1-Flash`，`openai` 默认 `gpt-4o-mini`，`anthropic` 默认 `claude-sonnet-4-6`） |
| `JOJO_BASE_URL` / `base_url` | 如 `http://127.0.0.1:3425/v1`（配置后若未设 `provider` 将自动推断为 `openai`） |
| `JOJO_API_KEY` / `api_key` | 远程 `openai` 和 `anthropic` 需要非空密钥。`magpie` 和本机 OpenAI 兼容服务可省略 |
| `JOJO_AUTO_APPROVE` / `auto_approve` | 自动批准工具和 CLI 卡点，保留硬拦截。桌面端的节点卡点仍需手动确认 |
| `JOJO_GIT_BASH` | 指定 Windows 下 Git Bash 路径（默认自动探测避开 WSL `System32\bash.exe`） |
| `JOJO_SYSTEM` / `system` | system prompt |
| `JOJO_SHELL_BACKEND` / `shell_backend` | shell 工具后端：`git-bash`（默认）或 `powershell` |
| `JOJO_WORKFLOW` / `workflow` | 自定义 workflow YAML 路径（缺省内置默认流水线） |
| `JOJO_DISCLAIMER` / `disclaimer` | 生成声明开关（Q5，默认关） |
| `JOJO_MASTERY_MAX_FOLLOWUPS` / `max_followups` | 费曼追问上限（S4：默认 5，0 = 不限） |

使用 Anthropic 时显式指定 `JOJO_PROVIDER=anthropic`，密钥由 `JOJO_API_KEY` 提供。默认前缀为 `https://api.anthropic.com/v1`，客户端追加 `/messages`，请求未指定输出上限时使用 4096。协议实现参照 [Messages API](https://platform.claude.com/docs/en/api/messages/create)、[SSE 事件](https://platform.claude.com/docs/en/build-with-claude/streaming) 和 [API 版本说明](https://platform.claude.com/docs/en/api/versioning)，当前使用 `anthropic-version: 2023-06-01`。切换到另一协议时不沿用配置文件中旧协议的地址、模型或密钥。

REPL 内命令：`/help` `/reset` `/usage` `/exit`（或 Ctrl+D）。界面常显本会话 token 累计用量。
日志走 `RUST_LOG`（默认 `info`，`RUST_LOG=debug` 看请求细节）。

## 状态

- **2026-12-29 · M6 G0–G4（已迁移至 GPUI 0.2.2 + gpui-component 0.5.1）和可选 M1-7 已完成**。Windows 本地工作区测试 **420 通过，0 失败，0 忽略**，包括 43 个 `jojo-app` 测试、28 个 GUI 测试、5 个 CLI 进程回归、14 个 TUI 测试和 8 个 Anthropic 协议测试。格式检查与严格 Clippy 均通过。GPUI 16 场景离线自截图已检查，业务验证使用临时作业和 MockProvider，HTTP 协议测试仅访问本机回环地址。

### 历史里程碑

- 2026-11-03：**M2 完成（内核成立 ★）**——ArtifactStore + Phase 状态机 + WorkflowEngine（节点卡点/goal 模式）+ 默认流水线 + SearchProvider + CLI run/resume/artifacts + 发布 workflow；185 测试全绿。
- 2026-11-04：**M3 完成（M3-6 可选未做）**——概念抽取 + 费曼教练（结构化判定/追问上限可配）+ 概念卡 + 掌握度报告 + `jojo mastery start`；208 测试全绿。
- 2026-11-04：**M4 完成**——computer-use（xcap/enigo/UIA，Gui 权限级）+ 多模态视觉回路 + 教学可视化标注（红圈/虚拟光标/轨迹/序号）+ 节点 GUI 模式 + `jojo teach` 教学与回放；303 测试全绿。
- 2026-11-04：**GUI 起步（M6-G0/G1）**——抽出 `jojo-app` 前端共享层（CLI/TUI 已接入，装配只写一份），新增 egui 桌面端 `jojo-gui`（会话流/工具卡片/审批弹窗/作业列表 + 自截图验收）。
- 2026-11-03：**M1 完成**（当时暂缓 M1-7）——Tool 体系 + ReAct 状态机 + 审批网关 + 六件套工具 + handlebars 提示词 + TUI；CLI `chat --tools` / `tui` 两个前端。
- 2026-11-03：**M0 完成**（类型层 + MockProvider + OpenAI 兼容流式 + 重试 + chat REPL + 单测/集成测试 + CI 基线）。
- 2026-11-01：workspace 骨架初始化完成（零第三方依赖）。
- 需求问卷 14 题已回答并落定（见 docs/decisions.md）：理工科作业为主，新增 computer-use 工具与「手把手教学」模式（M4），审批采用节点卡点 + goal 模式。
- 当前进度与下一步：见 [PLAN.md](PLAN.md)。

## 终端要求

TUI 以 Windows Terminal 为目标（Unicode / 真彩）；老 conhost 不保证效果。
