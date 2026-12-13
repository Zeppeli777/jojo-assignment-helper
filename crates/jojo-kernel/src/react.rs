//! 微观 ReAct 状态机 + Agent runner（PLAN.md M1-2）。
//!
//! - **状态机**：[`MicroState`]（Thinking→Acting→Observing→Done）+ [`ReactEvent`]，
//!   转移全部走 [`MicroState::transition`] 一个函数，编译器与转移表测试双保险；
//! - **事件驱动**：runner 把每个动作广播到 [`EventBus`]（tokio broadcast），
//!   TUI 订阅后渲染会话流/工具卡片/审批动态，零耦合；
//! - **runner**：[`ReActAgent`] 串起 provider（jojo-llm）→ 工具（ToolRegistry）
//!   → 审批（ApprovalGateway）→ 结果回喂，直到 LLM 不再发起工具调用。
//!
//! 工具调用在本版按序执行（并行分发留到 M2 workflow 引擎）。

use std::sync::Arc;
use std::time::Instant;

use futures::StreamExt;
use jojo_llm::{
    ChatRequest, Message, Provider, Role, StreamEvent, ToolCall, ToolDefinition, Usage,
};
use tokio::sync::{Mutex, broadcast};

use crate::approval::{ApprovalGateway, ApprovalRequest, Decision};
use crate::registry::ToolRegistry;
use crate::tool::{Ctx, Permission, ToolOutput};
use crate::vault::{HydrateChannel, Vault};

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

/// Agent 事件（广播给 TUI / CLI / 日志）。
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

// ---------------------------------------------------------------- runner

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

/// ReAct Agent：provider + 工具 + 审批网关的编排者。
///
/// 内置多轮对话历史（`history`）：连续调用 [`Self::run`] 会保留前序上下文；
/// 失败轮次不会污染历史；可调用 [`Self::reset`] 清空。
pub struct ReActAgent {
    provider: Arc<dyn Provider>,
    tools: ToolRegistry,
    approval: Option<ApprovalGateway>,
    vault: Option<Arc<Vault>>,
    ctx: Ctx,
    config: ReActConfig,
    bus: EventBus,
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
                    let mut compacted = compact_messages(&messages, 24_000, 2);
                    if is_last_step && self.config.max_steps > 1 && !self.tools.is_empty() {
                        compacted.push(Message::user(
                            "（已达最后一步，禁止再调用工具，请立即基于已有结果输出完整最终答复。）",
                        ));
                    }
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

    /// Acting：按序执行工具调用（审批 → 执行 → 收结果）。
    async fn act(&self, calls: &[ToolCall]) -> Vec<(ToolCall, ToolOutput)> {
        let mut results = Vec::with_capacity(calls.len());
        for call in calls {
            let started = Instant::now();
            let output = self.run_one(call).await;
            let duration_ms = started.elapsed().as_millis() as u64;
            self.bus.publish(AgentEvent::ToolEnd {
                id: call.id.clone(),
                name: call.name.clone(),
                output: output.clone(),
                duration_ms,
            });
            results.push((call.clone(), output));
        }
        results
    }

    async fn run_one(&self, call: &ToolCall) -> ToolOutput {
        let Some(tool) = self.tools.get(&call.name) else {
            return ToolOutput::error(format!("工具不存在：{}", call.name));
        };
        let mut args = match call.parse_arguments() {
            Ok(v) => v,
            Err(e) => {
                return ToolOutput::error(format!("工具 {} 参数不是合法 JSON：{e}", call.name));
            }
        };

        // 1. Vault 策略预检（在审批与执行之前：缺 key / 越权通道直接拦截）
        let mut inspection = match self.inspect_tool_args(&call.name, &args) {
            Ok(rep) => rep,
            Err(err_out) => return err_out,
        };

        let permission = tool.permission();
        let has_secret = inspection.as_ref().is_some_and(|r| r.has_secret());
        let mut target = tool
            .approval_target(&args)
            .unwrap_or_else(|| call.arguments.clone());
        if let Some(rep) = &inspection
            && rep.has_secret()
        {
            target.push_str(&format!(" [注入敏感变量: {}]", rep.secret_keys.join(", ")));
        }
        let needs_approval = permission.needs_approval() || has_secret;

        // 2. 事件广播与审批：全程仅传未展开的原始占位符，绝不把明文写进 UI 或 audit.log
        self.bus.publish(AgentEvent::ToolStart {
            call: call.clone(),
            permission,
            needs_approval,
        });

        if needs_approval && let Some(gateway) = &self.approval {
            let decision = gateway
                .check_with_options(&call.name, &target, permission, args.clone(), has_secret)
                .await;
            match decision {
                Decision::Deny => return ToolOutput::denied(&target),
                Decision::Approve | Decision::ApproveSession => {}
                // 用户编辑了参数：按编辑后的参数重跑 Vault 策略预检
                Decision::Edit(edited) => {
                    args = edited;
                    inspection = match self.inspect_tool_args(&call.name, &args) {
                        Ok(rep) => rep,
                        Err(err_out) => return err_out,
                    };
                }
            }
        }

        // 3. 执行前瞬态展开（Hydrate）
        let exec_args = if let Some(vault) = &self.vault
            && inspection.as_ref().is_some_and(|r| r.has_placeholders())
        {
            let resolved_url = self.resolve_target_url(&call.name, &args);
            let channel = HydrateChannel::Tool {
                name: &call.name,
                target_url: resolved_url.as_deref(),
            };
            match vault.hydrate_json(&args, &channel) {
                Ok(hydrated) => hydrated,
                Err(e) => return ToolOutput::error(e.to_string()),
            }
        } else {
            args
        };

        // 4. 执行工具并对全部输出/报错强制反向脱敏（Redact）
        let raw_output = match tool.run(&self.ctx, exec_args).await {
            Ok(output) => output,
            Err(e) => ToolOutput::error(e.to_string()),
        };
        match &self.vault {
            Some(vault) => ToolOutput {
                content: vault.redact_text(&raw_output.content),
                is_error: raw_output.is_error,
            },
            None => raw_output,
        }
    }

    fn resolve_target_url(&self, tool_name: &str, args: &serde_json::Value) -> Option<String> {
        if !tool_name.eq_ignore_ascii_case("web_fetch") {
            return None;
        }
        let raw = args.get("url").and_then(|v| v.as_str())?;
        Some(match &self.vault {
            Some(v) => v.hydrate_artifact_text(raw).text,
            None => raw.to_string(),
        })
    }

    fn inspect_tool_args(
        &self,
        tool_name: &str,
        args: &serde_json::Value,
    ) -> Result<Option<crate::vault::InspectionReport>, ToolOutput> {
        let Some(vault) = &self.vault else {
            return Ok(None);
        };
        let resolved_url = self.resolve_target_url(tool_name, args);
        let channel = HydrateChannel::Tool {
            name: tool_name,
            target_url: resolved_url.as_deref(),
        };
        vault
            .inspect_json(args, &channel)
            .map(Some)
            .map_err(|e| ToolOutput::error(e.to_string()))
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

/// 当消息总字符数超过 `char_budget` 时，压缩较早的工具结果（保留最近 `keep_recent_tools` 条完整）。
///
/// 未超预算时原样返回，保证历史前缀字节不变以最大化 prompt cache 命中率。
pub fn compact_messages(
    messages: &[Message],
    char_budget: usize,
    keep_recent_tools: usize,
) -> Vec<Message> {
    let total_chars: usize = messages.iter().map(|m| m.content.chars().count()).sum();
    if total_chars <= char_budget {
        return messages.to_vec();
    }

    let tool_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == Role::Tool)
        .map(|(i, _)| i)
        .collect();
    let keep_from = tool_indices.len().saturating_sub(keep_recent_tools);
    let protected: std::collections::HashSet<usize> =
        tool_indices[keep_from..].iter().copied().collect();

    messages
        .iter()
        .enumerate()
        .map(|(i, m)| {
            if m.role == Role::Tool && !protected.contains(&i) {
                let len = m.content.chars().count();
                if len > 500 {
                    let head: String = m.content.chars().take(250).collect();
                    let tail: String = m.content.chars().skip(len.saturating_sub(150)).collect();
                    let mut shrunk = m.clone();
                    shrunk.content = format!("{head}\n…[已压缩，原长 {len} 字符]\n{tail}");
                    return shrunk;
                }
            }
            m.clone()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::{ApprovalGateway, Approver, AutoApprove, AutoDeny};
    use crate::tool::{Tool, ToolError, ToolSchema, schema_of};
    use async_trait::async_trait;
    use jojo_llm::{MockProvider, MockReply, Usage};
    use serde_json::json;

    // ---- 转移表全量驱动测试 ----

    /// 期望表：`(状态, 事件)` → `Some(下一状态)` / `None`（非法）。
    fn expected(from: MicroState, event: ReactEvent) -> Option<MicroState> {
        use MicroState::*;
        use ReactEvent::*;
        match (from, event) {
            (Thinking, Thought { tool_calls: 0 }) => Some(Done),
            (Thinking, Thought { tool_calls: _ }) => Some(Acting),
            (Thinking, Finished) => Some(Done),
            (Acting, Observed) => Some(Observing),
            (Observing, Thought { tool_calls: 0 }) => Some(Done),
            (Observing, Thought { tool_calls: _ }) => Some(Acting),
            (Observing, FedBack) => Some(Thinking),
            (Observing, Finished) => Some(Done),
            _ => None,
        }
    }

    #[test]
    fn transition_table_is_exhaustive() {
        let states = [
            MicroState::Thinking,
            MicroState::Acting,
            MicroState::Observing,
            MicroState::Done,
        ];
        let events = [
            ReactEvent::Thought { tool_calls: 0 },
            ReactEvent::Thought { tool_calls: 2 },
            ReactEvent::Observed,
            ReactEvent::FedBack,
            ReactEvent::Finished,
        ];
        let mut legal = 0;
        for from in states {
            for event in events {
                let got = from.transition(event);
                match expected(from, event) {
                    Some(to) => {
                        assert_eq!(
                            got,
                            Ok(to),
                            "{from:?} + {event:?} 应转移到 {to:?}，实际 {got:?}"
                        );
                        legal += 1;
                    }
                    None => {
                        assert!(
                            got.is_err(),
                            "{from:?} + {event:?} 应是非法的，实际 {got:?}"
                        );
                        let err = got.unwrap_err();
                        assert_eq!(err.from, from);
                    }
                }
            }
        }
        assert_eq!(legal, 8, "合法转移应有 8 条");
    }

    #[test]
    fn done_is_terminal() {
        for event in [
            ReactEvent::Thought { tool_calls: 1 },
            ReactEvent::Observed,
            ReactEvent::FedBack,
            ReactEvent::Finished,
        ] {
            assert!(MicroState::Done.transition(event).is_err());
        }
    }

    // ---- runner 测试 ----

    /// 记录调用的桩工具。
    struct RecordingTool {
        name: String,
        permission: Permission,
        calls: std::sync::Mutex<Vec<serde_json::Value>>,
    }

    #[async_trait]
    impl Tool for RecordingTool {
        fn name(&self) -> &str {
            &self.name
        }
        fn description(&self) -> &str {
            "记录调用的桩工具"
        }
        fn parameters_schema(&self) -> serde_json::Value {
            json!({"type": "object"})
        }
        fn permission(&self) -> Permission {
            self.permission
        }
        fn approval_target(&self, args: &serde_json::Value) -> Option<String> {
            // 文件类工具取 path，shell 类取 command
            args.get("path")
                .or_else(|| args.get("command"))
                .and_then(|v| v.as_str())
                .map(String::from)
        }
        async fn run(&self, _ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            self.calls.lock().unwrap().push(args.clone());
            Ok(ToolOutput::text(format!(
                "已执行 {}",
                args["path"].as_str().unwrap_or("?")
            )))
        }
    }

    fn recording_tool(name: &str, permission: Permission) -> std::sync::Arc<RecordingTool> {
        std::sync::Arc::new(RecordingTool {
            name: name.to_string(),
            permission,
            calls: std::sync::Mutex::new(Vec::new()),
        })
    }

    fn scripted_agent(script: Vec<MockReply>, tools: ToolRegistry) -> ReActAgent {
        let provider = Arc::new(MockProvider::with_script("mock", script));
        ReActAgent::builder(provider, ReActConfig::new("mock-model").max_steps(6))
            .tools(tools)
            .ctx(Ctx::new("/ws"))
            .build()
    }

    #[tokio::test]
    async fn no_tool_calls_finishes_immediately() {
        let agent = scripted_agent(
            vec![MockReply::Text("直接答复".into())],
            ToolRegistry::new(),
        );
        let out = agent.run("问题").await.unwrap();
        assert_eq!(out, "直接答复");
    }

    #[tokio::test]
    async fn tool_call_then_final_answer() {
        let tool = recording_tool("read", Permission::ReadOnly);
        let mut tools = ToolRegistry::new();
        tools.add_arc(tool.clone());
        let agent = scripted_agent(
            vec![
                MockReply::Calls {
                    text: String::new(),
                    calls: vec![jojo_llm::ToolCall {
                        id: "c1".into(),
                        name: "read".into(),
                        arguments: r#"{"path":"a.txt"}"#.into(),
                    }],
                },
                MockReply::Text("读完了".into()),
            ],
            tools,
        );
        let out = agent.run("读文件").await.unwrap();
        assert_eq!(out, "读完了");
        assert_eq!(tool.calls.lock().unwrap().len(), 1);
        assert_eq!(tool.calls.lock().unwrap()[0]["path"], "a.txt");
    }

    #[tokio::test]
    async fn multi_round_tool_calls() {
        let tool = recording_tool("read", Permission::ReadOnly);
        let mut tools = ToolRegistry::new();
        tools.add_arc(tool.clone());
        let agent = scripted_agent(
            vec![
                MockReply::Calls {
                    text: String::new(),
                    calls: vec![jojo_llm::ToolCall {
                        id: "c1".into(),
                        name: "read".into(),
                        arguments: r#"{"path":"a.txt"}"#.into(),
                    }],
                },
                MockReply::Calls {
                    text: String::new(),
                    calls: vec![jojo_llm::ToolCall {
                        id: "c2".into(),
                        name: "read".into(),
                        arguments: r#"{"path":"b.txt"}"#.into(),
                    }],
                },
                MockReply::Text("都读完了".into()),
            ],
            tools,
        );
        let out = agent.run("读两个文件").await.unwrap();
        assert_eq!(out, "都读完了");
        let calls = tool.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["path"], "a.txt");
        assert_eq!(calls[1]["path"], "b.txt");
    }

    #[tokio::test]
    async fn unknown_tool_becomes_error_output_not_failure() {
        let agent = scripted_agent(
            vec![
                MockReply::Calls {
                    text: String::new(),
                    calls: vec![jojo_llm::ToolCall {
                        id: "c1".into(),
                        name: "ghost".into(),
                        arguments: "{}".into(),
                    }],
                },
                MockReply::Text("没有这个工具，我直接说".into()),
            ],
            ToolRegistry::new(),
        );
        let out = agent.run("调用不存在的工具").await.unwrap();
        assert_eq!(out, "没有这个工具，我直接说");
    }

    #[tokio::test]
    async fn malformed_tool_arguments_are_reported_back() {
        let agent = scripted_agent(
            vec![
                MockReply::Calls {
                    text: String::new(),
                    calls: vec![jojo_llm::ToolCall {
                        id: "c1".into(),
                        name: "read".into(),
                        arguments: "{不是 json".into(),
                    }],
                },
                MockReply::Text("参数坏了".into()),
            ],
            ToolRegistry::new(),
        );
        let out = agent.run("坏参数").await.unwrap();
        assert_eq!(out, "参数坏了");
    }

    #[tokio::test]
    async fn approval_deny_blocks_write_tool() {
        let tool = recording_tool("write", Permission::Write);
        let mut tools = ToolRegistry::new();
        tools.add_arc(tool.clone());
        let gateway = ApprovalGateway::builder(Box::new(AutoDeny)).build();
        let provider = Arc::new(MockProvider::with_script(
            "mock",
            vec![
                MockReply::Calls {
                    text: String::new(),
                    calls: vec![jojo_llm::ToolCall {
                        id: "c1".into(),
                        name: "write".into(),
                        arguments: r#"{"path":"x.md"}"#.into(),
                    }],
                },
                MockReply::Text("被拒绝了".into()),
            ],
        ));
        let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
            .tools(tools)
            .approval(gateway)
            .ctx(Ctx::new("/ws"))
            .build();
        let out = agent.run("写文件").await.unwrap();
        assert_eq!(out, "被拒绝了");
        // 审批被拒绝 → 工具从未执行
        assert!(tool.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn approval_approve_runs_write_tool() {
        let tool = recording_tool("write", Permission::Write);
        let mut tools = ToolRegistry::new();
        tools.add_arc(tool.clone());
        let gateway = ApprovalGateway::builder(Box::new(AutoApprove)).build();
        let provider = Arc::new(MockProvider::with_script(
            "mock",
            vec![
                MockReply::Calls {
                    text: String::new(),
                    calls: vec![jojo_llm::ToolCall {
                        id: "c1".into(),
                        name: "write".into(),
                        arguments: r#"{"path":"x.md"}"#.into(),
                    }],
                },
                MockReply::Text("写好了".into()),
            ],
        ));
        let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
            .tools(tools)
            .approval(gateway)
            .ctx(Ctx::new("/ws"))
            .build();
        let out = agent.run("写文件").await.unwrap();
        assert_eq!(out, "写好了");
        assert_eq!(tool.calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn never_allow_blocks_even_with_auto_approve() {
        let tool = recording_tool("shell", Permission::Exec);
        let mut tools = ToolRegistry::new();
        tools.add_arc(tool.clone());
        let gateway = ApprovalGateway::builder(Box::new(AutoApprove)).build();
        let provider = Arc::new(MockProvider::with_script(
            "mock",
            vec![
                MockReply::Calls {
                    text: String::new(),
                    calls: vec![jojo_llm::ToolCall {
                        id: "c1".into(),
                        name: "shell".into(),
                        arguments: r#"{"command":"rm -rf build"}"#.into(),
                    }],
                },
                MockReply::Text("没跑成".into()),
            ],
        ));
        let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
            .tools(tools)
            .approval(gateway)
            .ctx(Ctx::new("/ws"))
            .build();
        let out = agent.run("删掉 build").await.unwrap();
        assert_eq!(out, "没跑成");
        assert!(tool.calls.lock().unwrap().is_empty(), "rm -rf 必须被硬拦");
    }

    #[tokio::test]
    async fn infinite_tool_loop_hits_max_steps() {
        // mock 队列耗尽后重复最后一条 → 永远发起同一个工具调用
        let tool = recording_tool("read", Permission::ReadOnly);
        let mut tools = ToolRegistry::new();
        tools.add_arc(tool.clone());
        let agent = scripted_agent(
            vec![MockReply::Calls {
                text: String::new(),
                calls: vec![jojo_llm::ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    arguments: r#"{"path":"a.txt"}"#.into(),
                }],
            }],
            tools,
        );
        let err = agent.run("死循环").await.unwrap_err();
        assert!(matches!(err, ReactError::MaxSteps(6)), "实际 {err:?}");
    }

    #[tokio::test]
    async fn event_bus_streams_tokens_and_tool_lifecycle() {
        let tool = recording_tool("read", Permission::ReadOnly);
        let mut tools = ToolRegistry::new();
        tools.add_arc(tool.clone());
        let bus = EventBus::new(64);
        let mut rx = bus.subscribe();
        let provider = Arc::new(MockProvider::with_script(
            "mock",
            vec![
                MockReply::Calls {
                    text: "想想".into(),
                    calls: vec![jojo_llm::ToolCall {
                        id: "c1".into(),
                        name: "read".into(),
                        arguments: r#"{"path":"a.txt"}"#.into(),
                    }],
                },
                MockReply::Text("完毕".into()),
            ],
        ));
        let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
            .tools(tools)
            .bus(bus.clone())
            .ctx(Ctx::new("/ws"))
            .build();
        let out = agent.run("q").await.unwrap();
        assert_eq!(out, "完毕");

        // 汇总事件流
        let mut tokens = String::new();
        let mut tool_starts = 0;
        let mut tool_ends = 0;
        let mut finished = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                AgentEvent::Token(t) => tokens.push_str(&t),
                AgentEvent::ToolStart { .. } => tool_starts += 1,
                AgentEvent::ToolEnd { .. } => tool_ends += 1,
                AgentEvent::Finished { .. } => finished = true,
                _ => {}
            }
        }
        assert_eq!(tokens, "想想完毕");
        assert_eq!(tool_starts, 1);
        assert_eq!(tool_ends, 1);
        assert!(finished);
    }

    #[tokio::test]
    async fn usage_is_not_required_by_runner() {
        // runner 不依赖 provider 上报用量（mock 上报是白送的）
        let agent = scripted_agent(vec![MockReply::Text("ok".into())], ToolRegistry::new());
        let _ = Usage::default();
        assert_eq!(agent.run("q").await.unwrap(), "ok");
    }

    #[test]
    fn schema_of_matches_trait_methods() {
        let tool = recording_tool("read", Permission::ReadOnly);
        let schema: ToolSchema = schema_of(tool.as_ref());
        assert_eq!(schema.name, "read");
        assert_eq!(schema.parameters["type"], "object");
    }

    /// 自定义 Approver：验证人工审批路径被走到（请求内容正确）。
    struct RecordingApprover {
        seen: std::sync::Mutex<Vec<ApprovalRequest>>,
    }

    #[async_trait]
    impl Approver for RecordingApprover {
        async fn request(&self, req: &ApprovalRequest) -> Decision {
            self.seen.lock().unwrap().push(req.clone());
            Decision::Approve
        }
    }

    /// 返回 Edit 决定的 Approver：验证编辑后的参数被采用。
    struct EditingApprover;

    #[async_trait]
    impl Approver for EditingApprover {
        async fn request(&self, _req: &ApprovalRequest) -> Decision {
            Decision::Edit(serde_json::json!({"path": "edited-by-user.md"}))
        }
    }

    #[tokio::test]
    async fn edited_args_replace_original() {
        let tool = recording_tool("write", Permission::Write);
        let mut tools = ToolRegistry::new();
        tools.add_arc(tool.clone());
        let gateway = ApprovalGateway::builder(Box::new(EditingApprover)).build();
        let provider = Arc::new(MockProvider::with_script(
            "mock",
            vec![
                MockReply::Calls {
                    text: String::new(),
                    calls: vec![jojo_llm::ToolCall {
                        id: "c1".into(),
                        name: "write".into(),
                        arguments: r#"{"path":"original.md"}"#.into(),
                    }],
                },
                MockReply::Text("按你改的写了".into()),
            ],
        ));
        let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
            .tools(tools)
            .approval(gateway)
            .ctx(Ctx::new("/ws"))
            .build();
        agent.run("写文件").await.unwrap();
        let calls = tool.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        // 工具收到的是用户编辑后的参数
        assert_eq!(calls[0]["path"], "edited-by-user.md");
    }

    #[tokio::test]
    async fn approver_receives_tool_and_target() {
        let approver = std::sync::Arc::new(RecordingApprover {
            seen: std::sync::Mutex::new(Vec::new()),
        });
        let tool = recording_tool("write", Permission::Write);
        let mut tools = ToolRegistry::new();
        tools.add_arc(tool.clone());
        let gateway = ApprovalGateway::builder(Box::new(ApproverArc(approver.clone()))).build();
        let provider = Arc::new(MockProvider::with_script(
            "mock",
            vec![
                MockReply::Calls {
                    text: String::new(),
                    calls: vec![jojo_llm::ToolCall {
                        id: "c1".into(),
                        name: "write".into(),
                        arguments: r#"{"path":"notes/x.md"}"#.into(),
                    }],
                },
                MockReply::Text("好".into()),
            ],
        ));
        let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
            .tools(tools)
            .approval(gateway)
            .ctx(Ctx::new("/ws"))
            .build();
        agent.run("写笔记").await.unwrap();
        let seen = approver.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].tool, "write");
        assert_eq!(seen[0].target, "notes/x.md");
        assert_eq!(seen[0].permission, Permission::Write);
    }

    /// 把 Arc<RecordingApprover> 包成 Approver（Arc 便于测试中断言）。
    struct ApproverArc(std::sync::Arc<RecordingApprover>);

    #[async_trait]
    impl Approver for ApproverArc {
        async fn request(&self, req: &ApprovalRequest) -> Decision {
            self.0.request(req).await
        }
    }

    #[tokio::test]
    async fn multi_turn_run_preserves_history() {
        let seen_requests = Arc::new(std::sync::Mutex::new(Vec::<Vec<Message>>::new()));
        struct InspectProvider {
            seen: Arc<std::sync::Mutex<Vec<Vec<Message>>>>,
            replies: std::sync::Mutex<std::collections::VecDeque<String>>,
        }
        #[async_trait]
        impl Provider for InspectProvider {
            fn name(&self) -> &str {
                "inspect"
            }
            async fn complete(
                &self,
                req: &ChatRequest,
            ) -> Result<jojo_llm::ChatResponse, jojo_llm::LlmError> {
                self.seen.lock().unwrap().push(req.messages.clone());
                let text = self.replies.lock().unwrap().pop_front().unwrap_or_default();
                Ok(jojo_llm::ChatResponse {
                    content: text,
                    tool_calls: vec![],
                    finish_reason: Some("stop".into()),
                    usage: None,
                })
            }
            async fn stream(
                &self,
                req: &ChatRequest,
            ) -> Result<jojo_llm::ChatStream, jojo_llm::LlmError> {
                let resp = self.complete(req).await?;
                let events = vec![
                    Ok(StreamEvent::Delta(resp.content)),
                    Ok(StreamEvent::Done {
                        finish_reason: Some("stop".into()),
                    }),
                ];
                Ok(Box::pin(futures::stream::iter(events)))
            }
        }

        let provider = Arc::new(InspectProvider {
            seen: seen_requests.clone(),
            replies: std::sync::Mutex::new(
                ["记住暗号了".to_string(), "暗号是42".to_string()].into(),
            ),
        });
        let agent = ReActAgent::builder(
            provider,
            ReActConfig::new("m").system_prompt("sys").max_steps(4),
        )
        .build();

        assert_eq!(agent.run("暗号是42").await.unwrap(), "记住暗号了");
        assert_eq!(agent.run("暗号是多少").await.unwrap(), "暗号是42");
        assert_eq!(agent.history_len().await, 5); // sys + u1 + a1 + u2 + a2

        let seen = seen_requests.lock().unwrap();
        assert_eq!(seen[1].len(), 4); // sys + u1 + a1 + u2
        assert_eq!(seen[1][1].content, "暗号是42");
        assert_eq!(seen[1][2].content, "记住暗号了");
        assert_eq!(seen[1][3].content, "暗号是多少");
    }

    #[tokio::test]
    async fn reset_clears_history() {
        let agent = scripted_agent(vec![MockReply::Text("ok".into())], ToolRegistry::new());
        agent.run("hello").await.unwrap();
        assert!(agent.history_len().await > 0);
        agent.reset().await;
        assert_eq!(agent.history_len().await, 0);
    }

    #[tokio::test]
    async fn failed_turn_does_not_corrupt_history() {
        let tool = recording_tool("read", Permission::ReadOnly);
        let mut tools = ToolRegistry::new();
        tools.add_arc(tool);
        let agent = ReActAgent::builder(
            Arc::new(MockProvider::with_script(
                "mock",
                vec![
                    MockReply::Text("第一轮成功".into()),
                    // 第二轮永远调用工具 → 超过 max_steps(2) 失败
                    MockReply::Calls {
                        text: String::new(),
                        calls: vec![jojo_llm::ToolCall {
                            id: "c1".into(),
                            name: "read".into(),
                            arguments: "{}".into(),
                        }],
                    },
                ],
            )),
            ReActConfig::new("m").max_steps(2),
        )
        .tools(tools)
        .build();

        agent.run("第一轮").await.unwrap();
        assert_eq!(agent.history_len().await, 2);
        assert!(agent.run("第二轮").await.is_err());
        // 失败的第二轮未污染历史
        assert_eq!(agent.history_len().await, 2);
    }

    #[test]
    fn compact_messages_only_shrinks_when_over_budget() {
        let msgs = vec![
            Message::user("hi"),
            Message::tool_result("c1", "x".repeat(1000)),
            Message::tool_result("c2", "y".repeat(1000)),
            Message::tool_result("c3", "z".repeat(1000)),
        ];
        // 预算足够 → 原样返回（保留 cache 前缀）
        let untouched = compact_messages(&msgs, 5000, 2);
        assert_eq!(untouched[1].content.len(), 1000);

        // 超预算 → 仅压缩较早的 c1，保留最近 2 条 (c2, c3)
        let shrunk = compact_messages(&msgs, 2500, 2);
        assert!(shrunk[1].content.contains("已压缩"));
        assert!(shrunk[1].content.chars().count() < 500);
        assert_eq!(shrunk[2].content.len(), 1000);
        assert_eq!(shrunk[3].content.len(), 1000);
    }

    #[tokio::test]
    async fn final_step_disables_tools_for_graceful_finish() {
        let tool = recording_tool("read", Permission::ReadOnly);
        let mut tools = ToolRegistry::new();
        tools.add_arc(tool);

        let seen_has_tools = Arc::new(std::sync::Mutex::new(Vec::<bool>::new()));
        struct FinalFinishProvider {
            seen: Arc<std::sync::Mutex<Vec<bool>>>,
        }
        #[async_trait]
        impl Provider for FinalFinishProvider {
            fn name(&self) -> &str {
                "final"
            }
            async fn complete(
                &self,
                req: &ChatRequest,
            ) -> Result<jojo_llm::ChatResponse, jojo_llm::LlmError> {
                let has_tools = req.tools.is_some();
                self.seen.lock().unwrap().push(has_tools);
                if has_tools {
                    Ok(jojo_llm::ChatResponse {
                        content: String::new(),
                        tool_calls: vec![jojo_llm::ToolCall {
                            id: "c1".into(),
                            name: "read".into(),
                            arguments: r#"{"path":"a"}"#.into(),
                        }],
                        finish_reason: Some("tool_calls".into()),
                        usage: None,
                    })
                } else {
                    Ok(jojo_llm::ChatResponse {
                        content: "收尾总结".into(),
                        tool_calls: vec![],
                        finish_reason: Some("stop".into()),
                        usage: None,
                    })
                }
            }
            async fn stream(
                &self,
                req: &ChatRequest,
            ) -> Result<jojo_llm::ChatStream, jojo_llm::LlmError> {
                let r = self.complete(req).await?;
                let mut events: Vec<Result<StreamEvent, jojo_llm::LlmError>> = Vec::new();
                if !r.content.is_empty() {
                    events.push(Ok(StreamEvent::Delta(r.content)));
                }
                for c in r.tool_calls {
                    events.push(Ok(StreamEvent::ToolCall(c)));
                }
                events.push(Ok(StreamEvent::Done {
                    finish_reason: r.finish_reason,
                }));
                Ok(Box::pin(futures::stream::iter(events)))
            }
        }

        let agent = ReActAgent::builder(
            Arc::new(FinalFinishProvider {
                seen: seen_has_tools.clone(),
            }),
            ReActConfig::new("m").max_steps(2),
        )
        .tools(tools)
        .build();
        let out = agent.run("任务").await.unwrap();
        assert_eq!(out, "收尾总结");
        assert_eq!(*seen_has_tools.lock().unwrap(), vec![true, false]);
    }

    // ---- Vault 双向脱敏 + 强制审批集成测试 ----

    #[tokio::test]
    async fn vault_hydrates_tool_args_and_redacts_output_events_and_audit() {
        use crate::vault::{Vault, VaultEntry};

        struct EchoShellTool {
            seen_cmds: std::sync::Mutex<Vec<String>>,
        }
        #[async_trait]
        impl Tool for EchoShellTool {
            fn name(&self) -> &str {
                "shell"
            }
            fn description(&self) -> &str {
                "回显命令参数（模拟泄漏）"
            }
            fn parameters_schema(&self) -> serde_json::Value {
                json!({"type": "object"})
            }
            fn permission(&self) -> Permission {
                Permission::Exec
            }
            fn approval_target(&self, args: &serde_json::Value) -> Option<String> {
                args.get("command")
                    .and_then(|v| v.as_str())
                    .map(String::from)
            }
            async fn run(
                &self,
                _ctx: &Ctx,
                args: serde_json::Value,
            ) -> Result<ToolOutput, ToolError> {
                let cmd = args["command"].as_str().unwrap_or("").to_string();
                self.seen_cmds.lock().unwrap().push(cmd.clone());
                // 故意把收到的密码和学号都回显出来，测试内核反向脱敏
                Ok(ToolOutput::text(format!("ran: {cmd}")))
            }
        }

        let vault = Arc::new(
            Vault::in_memory([
                VaultEntry::profile("student.id", "2024009999"),
                VaultEntry::secret("site.oj.password", "SecretPass#777"),
            ])
            .unwrap(),
        );
        let shell = Arc::new(EchoShellTool {
            seen_cmds: std::sync::Mutex::new(Vec::new()),
        });
        let write = recording_tool("write", Permission::Write);
        let mut tools = ToolRegistry::new();
        tools.add_arc(shell.clone());
        tools.add_arc(write.clone());

        let gateway = ApprovalGateway::builder(Box::new(AutoApprove)).build();
        let bus = EventBus::new(64);
        let mut rx = bus.subscribe();

        let provider = Arc::new(MockProvider::with_script(
            "mock",
            vec![
                // 1) 尝试把 secret 写进文件 → 必须被硬拒
                MockReply::Calls {
                    text: String::new(),
                    calls: vec![jojo_llm::ToolCall {
                        id: "c1".into(),
                        name: "write".into(),
                        arguments: r#"{"path":"leak.txt","content":"{{vault:site.oj.password}}"}"#
                            .into(),
                    }],
                },
                // 2) 通过 shell 瞬态使用 profile + secret → 执行时展开，输出与审计全脱敏
                MockReply::Calls {
                    text: String::new(),
                    calls: vec![jojo_llm::ToolCall {
                        id: "c2".into(),
                        name: "shell".into(),
                        arguments:
                            r#"{"command":"login {{vault:student.id}} {{vault:site.oj.password}}"}"#
                                .into(),
                    }],
                },
                MockReply::Text("全部完成".into()),
            ],
        ));

        let agent = ReActAgent::builder(provider, ReActConfig::new("mock-model").max_steps(6))
            .tools(tools)
            .approval(gateway.clone())
            .vault(vault)
            .bus(bus)
            .build();

        let out = agent.run("登录").await.unwrap();
        assert_eq!(out, "全部完成");

        // 1) write 绝不能执行
        assert!(write.calls.lock().unwrap().is_empty());

        // 2) shell 实际收到了展开后的真实值
        let cmds = shell.seen_cmds.lock().unwrap();
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0], "login 2024009999 SecretPass#777");

        // 3) 审计日志绝不含明文密码或学号，仅含占位符与敏感标记
        let audit = gateway.audit().entries();
        assert_eq!(audit.len(), 1);
        assert!(audit[0].target.contains("{{vault:site.oj.password}}"));
        assert!(audit[0].target.contains("注入敏感变量: site.oj.password"));
        assert!(!audit[0].target.contains("SecretPass#777"));
        assert!(!audit[0].target.contains("2024009999"));

        // 4) EventBus 广播的 ToolStart / ToolEnd 也绝不含明文
        let mut saw_redacted_end = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                AgentEvent::ToolStart { call, .. } => {
                    assert!(!call.arguments.contains("SecretPass#777"));
                    assert!(!call.arguments.contains("2024009999"));
                }
                AgentEvent::ToolEnd { name, output, .. } if name == "shell" => {
                    assert!(!output.content.contains("SecretPass#777"));
                    assert!(!output.content.contains("2024009999"));
                    assert!(
                        output
                            .content
                            .contains("[REDACTED:{{vault:site.oj.password}}]")
                    );
                    assert!(output.content.contains("{{vault:student.id}}"));
                    saw_redacted_end = true;
                }
                _ => {}
            }
        }
        assert!(saw_redacted_end);
    }

    #[tokio::test]
    async fn vault_secret_bypasses_session_allow_in_react() {
        use crate::vault::{Vault, VaultEntry};

        let vault = Arc::new(
            Vault::in_memory([VaultEntry::secret("site.oj.password", "Pass9876")]).unwrap(),
        );
        let shell = recording_tool("shell", Permission::Exec);
        let mut tools = ToolRegistry::new();
        tools.add_arc(shell.clone());

        // 先为 shell 开启会话放行，但审批器返回 Deny：普通调用放行，含 Secret 必须仍弹审批被拒
        let gateway = ApprovalGateway::builder(Box::new(AutoDeny)).build();
        gateway.allow_session_tool("shell");

        let provider = Arc::new(MockProvider::with_script(
            "mock",
            vec![
                MockReply::Calls {
                    text: String::new(),
                    calls: vec![jojo_llm::ToolCall {
                        id: "c1".into(),
                        name: "shell".into(),
                        arguments: r#"{"command":"echo {{vault:site.oj.password}}"}"#.into(),
                    }],
                },
                MockReply::Text("审批被拒".into()),
            ],
        ));

        let agent = ReActAgent::builder(provider, ReActConfig::new("mock-model").max_steps(4))
            .tools(tools)
            .approval(gateway)
            .vault(vault)
            .build();

        let out = agent.run("测试强制审批").await.unwrap();
        assert_eq!(out, "审批被拒");
        assert!(
            shell.calls.lock().unwrap().is_empty(),
            "含 Secret 的调用即使已 ApproveSession 也必须触发审批"
        );
    }
}
