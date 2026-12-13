//! ReAct 主循环驱动器：[`ReActAgent`] 与 [`ReActAgentBuilder`]。
//!
//! 驱动 `Thinking → Acting → Observing → Done` 微观状态机，
//! 负责多轮历史提交、流式调用 provider 以及状态变更事件广播。

use std::sync::Arc;

use futures::StreamExt;
use jojo_llm::{ChatRequest, Message, Provider, StreamEvent, ToolCall, ToolDefinition, Usage};
use tokio::sync::Mutex;

use crate::approval::ApprovalGateway;
use crate::registry::ToolRegistry;
use crate::tool::{Ctx, ToolOutput};
use crate::vault::Vault;

use super::budget;
use super::{AgentEvent, EventBus, MicroState, ReActConfig, ReactError, ReactEvent};

/// ReAct Agent：provider + 工具 + 审批网关的编排者。
///
/// 内置多轮对话历史（`history`）：连续调用 [`Self::run`] 会保留前序上下文；
/// 失败轮次不会污染历史；可调用 [`Self::reset`] 清空。
pub struct ReActAgent {
    pub(super) provider: Arc<dyn Provider>,
    pub(super) tools: ToolRegistry,
    pub(super) approval: Option<ApprovalGateway>,
    pub(super) vault: Option<Arc<Vault>>,
    pub(super) ctx: Ctx,
    pub(super) config: ReActConfig,
    pub(super) bus: EventBus,
    history: Mutex<Vec<Message>>,
}

impl std::fmt::Debug for ReActAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReActAgent")
            .field("provider", &self.provider.name())
            .field("tools", &self.tools)
            .field("approval", &self.approval.is_some())
            .field("vault", &self.vault.is_some())
            .field("config", &self.config)
            .finish()
    }
}

/// [`ReActAgent`] 构建器。
pub struct ReActAgentBuilder {
    provider: Arc<dyn Provider>,
    tools: ToolRegistry,
    approval: Option<ApprovalGateway>,
    vault: Option<Arc<Vault>>,
    ctx: Ctx,
    config: ReActConfig,
    bus: EventBus,
}

impl ReActAgent {
    pub fn builder(provider: Arc<dyn Provider>, config: ReActConfig) -> ReActAgentBuilder {
        ReActAgentBuilder {
            provider,
            tools: ToolRegistry::new(),
            approval: None,
            vault: None,
            ctx: Ctx::new("."),
            config,
            bus: EventBus::default(),
        }
    }

    pub fn bus(&self) -> &EventBus {
        &self.bus
    }

    pub fn tools(&self) -> &ToolRegistry {
        &self.tools
    }

    /// 清空多轮对话历史（`/reset`）。
    pub async fn reset(&self) {
        self.history.lock().await.clear();
    }

    /// 当前历史消息条数（测试/状态查看用）。
    pub async fn history_len(&self) -> usize {
        self.history.lock().await.len()
    }

    /// 跑一轮对话：保留多轮上下文，返回最终文本（无工具调用时的 LLM 答复，或全部工具完成后的总结）。
    pub async fn run(&self, input: &str) -> Result<String, ReactError> {
        let mut messages = {
            let guard = self.history.lock().await;
            let mut m = guard.clone();
            if m.is_empty()
                && let Some(sys) = &self.config.system_prompt
            {
                m.push(Message::system(sys.clone()));
            }
            m
        };
        messages.push(Message::user(input.to_string()));

        let mut state = MicroState::Thinking;
        let mut steps = 0usize;
        let mut final_text = String::new();
        // Thinking 产出、Acting 消费、Observing 回喂的暂存
        let mut pending_text = String::new();
        let mut pending_calls: Vec<ToolCall> = Vec::new();
        let mut pending_results: Vec<(ToolCall, ToolOutput)> = Vec::new();

        loop {
            match state {
                MicroState::Thinking => {
                    if steps >= self.config.max_steps {
                        let err = format!("超过最大步数 {}", self.config.max_steps);
                        self.bus.publish(AgentEvent::Failed { error: err.clone() });
                        return Err(ReactError::MaxSteps(self.config.max_steps));
                    }
                    steps += 1;
                    let is_last_step = steps >= self.config.max_steps;
                    let compacted = budget::prepare_turn_messages(
                        &messages,
                        is_last_step,
                        self.config.max_steps,
                        !self.tools.is_empty(),
                    );
                    let (text, calls) = self.think(&compacted, !is_last_step).await?;
                    pending_text = text;
                    pending_calls = calls;
                    let next = MicroState::Thinking.transition(ReactEvent::Thought {
                        tool_calls: pending_calls.len(),
                    })?;
                    if next == MicroState::Done {
                        final_text = pending_text.clone();
                    }
                    self.shift(&mut state, next);
                }
                MicroState::Acting => {
                    pending_results = self.act(&pending_calls).await;
                    let next = MicroState::Acting.transition(ReactEvent::Observed)?;
                    self.shift(&mut state, next);
                }
                MicroState::Observing => {
                    if !pending_calls.is_empty() {
                        // 回喂：assistant(发起的调用) + 每个调用一条 tool 结果
                        messages.push(Message::assistant_with_tool_calls(
                            std::mem::take(&mut pending_text),
                            std::mem::take(&mut pending_calls),
                        ));
                        for (call, output) in std::mem::take(&mut pending_results) {
                            messages.push(Message::tool_result(call.id, output.content));
                        }
                    }
                    let next = MicroState::Observing.transition(ReactEvent::FedBack)?;
                    self.shift(&mut state, next);
                }
                MicroState::Done => break,
            }
        }

        // 仅在整轮成功完成后提交历史（失败轮次不污染历史）
        messages.push(Message::assistant(final_text.clone()));
        *self.history.lock().await = messages;

        self.bus.publish(AgentEvent::Finished {
            text: final_text.clone(),
        });
        Ok(final_text)
    }

    fn shift(&self, state: &mut MicroState, next: MicroState) {
        if next != *state {
            self.bus.publish(AgentEvent::State {
                from: *state,
                to: next,
            });
        }
        *state = next;
    }

    /// Thinking：调 provider 流式拿文本 + 工具调用（`allow_tools=false` 时不挂 tools，促使模型收尾）。
    async fn think(
        &self,
        messages: &[Message],
        allow_tools: bool,
    ) -> Result<(String, Vec<ToolCall>), ReactError> {
        let mut req = ChatRequest::new(&self.config.model, messages.to_vec()).streaming();
        if let Some(t) = self.config.temperature {
            req = req.temperature(t);
        }
        if let Some(m) = self.config.max_tokens {
            req = req.max_tokens(m);
        }
        if allow_tools {
            let schemas = self.tools.schemas();
            if !schemas.is_empty() {
                let defs: Vec<ToolDefinition> = schemas.iter().map(|s| s.to_llm()).collect();
                req = req.tools(defs);
            }
        }

        let mut stream = self.provider.stream(&req).await?;
        let mut text = String::new();
        let mut calls = Vec::new();
        let mut turn_usage: Option<Usage> = None;
        while let Some(event) = stream.next().await {
            match event? {
                StreamEvent::Delta(t) => {
                    self.bus.publish(AgentEvent::Token(t.clone()));
                    text.push_str(&t);
                }
                StreamEvent::ToolCall(c) => calls.push(c),
                StreamEvent::Usage(u) => turn_usage = Some(u),
                StreamEvent::Done { .. } => {}
            }
        }
        if let Some(u) = turn_usage {
            self.bus.publish(AgentEvent::Usage(u));
        }
        self.bus.publish(AgentEvent::Thought {
            text: text.clone(),
            tool_calls: calls.len(),
        });
        Ok((text, calls))
    }
}

impl ReActAgentBuilder {
    pub fn tools(mut self, tools: ToolRegistry) -> Self {
        self.tools = tools;
        self
    }

    pub fn approval(mut self, gateway: ApprovalGateway) -> Self {
        self.approval = Some(gateway);
        self
    }

    pub fn vault(mut self, vault: Arc<Vault>) -> Self {
        self.vault = Some(vault);
        self
    }

    pub fn ctx(mut self, ctx: Ctx) -> Self {
        self.ctx = ctx;
        self
    }

    pub fn bus(mut self, bus: EventBus) -> Self {
        self.bus = bus;
        self
    }

    pub fn build(self) -> ReActAgent {
        ReActAgent {
            provider: self.provider,
            tools: self.tools,
            approval: self.approval,
            vault: self.vault,
            ctx: self.ctx,
            config: self.config,
            bus: self.bus,
            history: Mutex::new(Vec::new()),
        }
    }
}
