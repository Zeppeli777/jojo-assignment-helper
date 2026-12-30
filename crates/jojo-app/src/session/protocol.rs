//! 前端 ↔ 后台统一命令与事件协议（TUI / GUI 共用）。

use jojo_kernel::react::AgentEvent;

use crate::ApprovalPrompt;

/// 前端发给后台运行时的控制命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionCommand {
    /// 提交一轮用户输入。
    Submit(String),
    /// 取消进行中的 agent 任务。
    Cancel,
    /// 重置多轮对话历史。
    Reset,
    /// 重读配置（`jojo.toml` / 环境变量）并重建 agent 会话。
    Reconfigure,
    /// 直接应用新的配置与工作区并重建 agent 会话（GUI 设置面板用）。
    Apply {
        config: Box<crate::Config>,
        workspace: std::path::PathBuf,
    },
}

/// 后台运行时发给前端的状态事件。
#[derive(Debug)]
pub enum SessionEvent {
    /// 内核 ReAct 事件（流式 token / 工具生命周期 / 审批广播 / 用量 / 完成 / 失败）。
    Agent(AgentEvent),
    /// 需要用户人工审批（携带 oneshot 回执通道）。
    Approval(ApprovalPrompt),
    /// 一轮对话任务结束（无论成功、取消或出错，均回到空闲态）。
    TurnFinished { error: Option<String> },
    /// 配置重载完成，携带最新的 provider / model 展示标签。
    Reconfigured { provider: String, model: String },
    /// 瞬态提示消息（状态栏 / 顶部提示胶囊）。
    Notice(String),
}

/// 会话运行状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionStatus {
    #[default]
    Idle,
    /// 等待 LLM 响应或流式输出中。
    Thinking,
    /// 工具分发/执行中。
    RunningTools,
}

impl SessionStatus {
    /// 当前是否处于忙碌状态（非空闲）。
    pub fn is_busy(self) -> bool {
        self != Self::Idle
    }
}
