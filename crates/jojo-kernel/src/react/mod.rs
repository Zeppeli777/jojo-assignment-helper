//! 微观 ReAct 状态机 + Agent runner（PLAN.md M1-2）。
//!
//! 按职责拆分为四个子模块，对外保持 [`jojo_kernel::react`](self) API 兼容：
//! - [`loop_driver`]：[`ReActAgent`] / [`ReActAgentBuilder`] 与 Thinking → Acting → Observing → Done 主循环；
//! - [`tool_dispatch`]：Acting 阶段工具分发、参数校验、审批网关交互与事件广播；
//! - [`redaction_hook`]：Vault 策略预检、审批目标标注、执行前瞬态展开（Hydrate）与输出反向脱敏（Redact）；
//! - [`budget`]：上下文字符预算压缩（[`compact_messages`]）与末步收尾收敛。

pub mod budget;
pub mod loop_driver;
pub mod redaction_hook;
pub mod tool_dispatch;

#[cfg(test)]
mod tests;

use jojo_llm::{ToolCall, Usage};
use tokio::sync::broadcast;

use crate::approval::{ApprovalRequest, Decision};
use crate::tool::{Permission, ToolOutput};

pub use budget::compact_messages;
pub use loop_driver::{ReActAgent, ReActAgentBuilder};

// ---------------------------------------------------------------- 状态机

/// 微观 ReAct 状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MicroState {
    /// 等待 LLM 决策（即将调用 provider）。
    Thinking,
    /// 正在分发/执行工具调用。
    Acting,
    /// 工具结果已到手，等待回喂进上下文。
    Observing,
    /// 本轮对话结束（LLM 给出最终答复，或无调用直接收尾）。
    Done,
}

impl MicroState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Thinking => "thinking",
            Self::Acting => "acting",
            Self::Observing => "observing",
            Self::Done => "done",
        }
    }
}

/// 状态机事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReactEvent {
    /// LLM 给出回应；`tool_calls` 为本轮发起的调用数（0 = 直接收尾）。
    Thought { tool_calls: usize },
    /// 工具结果全部回来。
    Observed,
    /// 结果已回喂进上下文，可以进入下一轮。
    FedBack,
    /// 外部要求终止（取消/达到步数上限前的主动收尾）。
    Finished,
}

impl ReactEvent {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Thought { .. } => "thought",
            Self::Observed => "observed",
            Self::FedBack => "fed_back",
            Self::Finished => "finished",
        }
    }
}

/// 非法状态转移。
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("非法的状态转移: {from:?} --{event}--> ?")]
pub struct InvalidTransition {
    pub from: MicroState,
    pub event: &'static str,
}

impl MicroState {
    /// 显式转移函数：全部合法转移在此列举，非法组合返回
    /// [`InvalidTransition`]（编译器穷尽性 + 转移表测试双保险）。
    ///
    /// ```text
    ///              Thought(0)   Thought(n)   Observed   FedBack   Finished
    /// Thinking     Done          Acting       -          -         Done
    /// Acting       -             -             Observing  -         -
    /// Observing    Done          Acting       -          Thinking  Done
    /// Done         -             -            -          -         -
    /// ```
    pub fn transition(self, event: ReactEvent) -> Result<MicroState, InvalidTransition> {
        use MicroState::*;
        let next = match (self, event) {
            (Thinking, ReactEvent::Thought { tool_calls: 0 }) => Done,
            (Thinking, ReactEvent::Thought { tool_calls: _ }) => Acting,
            (Thinking, ReactEvent::Finished) => Done,
            (Acting, ReactEvent::Observed) => Observing,
            (Observing, ReactEvent::Thought { tool_calls: 0 }) => Done,
            (Observing, ReactEvent::Thought { tool_calls: _ }) => Acting,
            (Observing, ReactEvent::FedBack) => Thinking,
            (Observing, ReactEvent::Finished) => Done,
            (from, event) => {
                return Err(InvalidTransition {
                    from,
                    event: event.as_str(),
                });
            }
        };
        Ok(next)
    }
}

// ---------------------------------------------------------------- 事件总线

/// Agent 事件（广播给 TUI / CLI / GUI / 日志）。
#[derive(Debug, Clone)]
pub enum AgentEvent {
    /// 状态转移。
    State { from: MicroState, to: MicroState },
    /// 流式文本增量。
    Token(String),
    /// 一轮 LLM 回应完成（可能同时发起工具调用）。
    Thought { text: String, tool_calls: usize },
    /// 工具调用开始（审批前）。
    ToolStart {
        call: ToolCall,
        permission: Permission,
        needs_approval: bool,
    },
    /// 工具调用结束（含审批被拒绝转成的错误输出）。
    ToolEnd {
        id: String,
        name: String,
        output: ToolOutput,
        duration_ms: u64,
    },
    /// 审批决定（自动放行/硬拦/人工决定都广播，供 UI 展示）。
    Approval {
        request: ApprovalRequest,
        decision: Decision,
        source: String,
    },
    /// 本轮 LLM 用量（provider 支持时才给）。
    Usage(Usage),
    /// 最终答复。
    Finished { text: String },
    /// 失败（错误已终结本轮）。
    Failed { error: String },
}

/// tokio broadcast 事件总线。接收端滞后会收到 `Lagged`（UI 应跳过快进）。
#[derive(Debug, Clone)]
pub struct EventBus {
    tx: broadcast::Sender<AgentEvent>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Self { tx }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AgentEvent> {
        self.tx.subscribe()
    }

    pub fn publish(&self, event: AgentEvent) {
        // 没有接收端时丢弃即可（headless 场景）
        let _ = self.tx.send(event);
    }

    pub fn sender(&self) -> broadcast::Sender<AgentEvent> {
        self.tx.clone()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(256)
    }
}

// ---------------------------------------------------------------- 错误与配置

/// runner 错误。
#[derive(Debug, thiserror::Error)]
pub enum ReactError {
    #[error("超过最大步数 {0}（疑似工具调用死循环）")]
    MaxSteps(usize),

    #[error("LLM 错误: {0}")]
    Llm(#[from] jojo_llm::LlmError),

    #[error("工具错误: {0}")]
    Tool(String),

    #[error("状态机错误: {0}")]
    InvalidTransition(#[from] InvalidTransition),
}

/// runner 配置。
#[derive(Debug, Clone)]
pub struct ReActConfig {
    pub model: String,
    pub system_prompt: Option<String>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    /// 单轮对话最大 LLM 步数（防死循环，默认 12）。
    pub max_steps: usize,
}

impl ReActConfig {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            system_prompt: None,
            temperature: None,
            max_tokens: None,
            max_steps: 12,
        }
    }

    pub fn system_prompt(mut self, prompt: impl Into<String>) -> Self {
        self.system_prompt = Some(prompt.into());
        self
    }

    pub fn max_steps(mut self, steps: usize) -> Self {
        self.max_steps = steps.max(1);
        self
    }
}
