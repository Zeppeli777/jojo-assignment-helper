//! WorkflowEngine：节点卡点审批 + goal 模式 + 断点恢复（PLAN.md M2-4）。
//!
//! 按职责拆分为四个子模块，对外保持 [`WorkflowEngine`] API 兼容：
//! - [`driver`]：游标推进循环、卡点确认、修订打回循环控制与归档收尾；
//! - [`node_runner`]：单节点执行（阶段推进 → 工具子集/GUI 挂载 → system/inputs 提示词 → Vault 脱敏/展开 → ReActAgent）；
//! - [`verdict`]：reviewer 节点 `VERDICT: PASS|REVISE` 协议解析；
//! - [`tests`]：流水线全路径、断点恢复与 Vault 联动集成测试。

mod driver;
mod node_runner;
mod verdict;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use async_trait::async_trait;
use jojo_kernel::ToolRegistry;
use jojo_kernel::Vault;
use jojo_kernel::approval::ApprovalGateway;
use jojo_kernel::artifact::ArtifactStore;
use jojo_kernel::phase::Phase;
use jojo_kernel::react::EventBus;
use jojo_kernel::tool::Ctx;
use jojo_llm::Provider;
use regex::Regex;

use crate::definition::{NodeDef, WorkflowDefinition};
use crate::prompts::NodePromptRenderer;

/// 引擎配置。
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub model: String,
    /// 每个节点内 ReAct 的最大步数。
    pub max_steps: usize,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    /// 生成声明（Q5：默认关）。
    pub disclaimer: bool,
    /// 输入材料喂给 LLM 时的单工件截断字符数。
    pub input_char_limit: usize,
    /// 一次 run() 内最大节点执行次数（防自定义定义的无条件循环打乒乓）。
    pub max_node_runs: usize,
}

impl EngineConfig {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            max_steps: 12,
            temperature: None,
            max_tokens: None,
            disclaimer: false,
            input_char_limit: 6000,
            max_node_runs: 64,
        }
    }

    pub fn max_steps(mut self, steps: usize) -> Self {
        self.max_steps = steps.max(1);
        self
    }

    /// 一次 run() 内最大节点执行次数（防自定义定义的无条件循环打乒乓）。
    pub fn max_node_runs(mut self, n: usize) -> Self {
        self.max_node_runs = n.max(1);
        self
    }

    pub fn temperature(mut self, t: f32) -> Self {
        self.temperature = Some(t);
        self
    }

    pub fn max_tokens(mut self, n: u32) -> Self {
        self.max_tokens = Some(n);
        self
    }

    /// 生成声明（Q5：默认关）。
    pub fn disclaimer(mut self, on: bool) -> Self {
        self.disclaimer = on;
        self
    }
}

/// 卡点审批前端（CLI 实现 S1：工件清单 + 摘要 + y/N）。
#[async_trait]
pub trait CheckpointApprover: Send + Sync {
    /// 展示节点完成摘要，返回是否继续。返回 false → 暂停（resume 后继续）。
    async fn confirm(&self, node: &NodeDef, summary: &str) -> bool;
}

/// 全部放行（goal 模式 / 测试）。
pub struct AutoConfirm;

#[async_trait]
impl CheckpointApprover for AutoConfirm {
    async fn confirm(&self, _node: &NodeDef, _summary: &str) -> bool {
        true
    }
}

/// 全部拒绝（测试暂停路径）。
pub struct AutoDecline;

#[async_trait]
impl CheckpointApprover for AutoDecline {
    async fn confirm(&self, _node: &NodeDef, _summary: &str) -> bool {
        false
    }
}

/// 一轮 `run()` 的结局。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    /// 全部节点完成且已归档。
    Completed,
    /// 在卡点/暂停处停下（`node` = 停留处节点 id）。
    Paused { node: String },
}

/// 引擎错误。
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("工件协议错误: {0}")]
    Artifact(#[from] jojo_kernel::ArtifactError),

    #[error("阶段无路可走: {from:?} → {to:?}（节点 {}）", .node)]
    NoPhasePath {
        from: Phase,
        to: Phase,
        node: String,
    },

    #[error("提示词错误: {0}")]
    Prompt(String),

    #[error("agent 错误: {0}")]
    React(#[from] jojo_kernel::ReactError),

    #[error("节点 {id} 产出为空")]
    EmptyOutput { id: String },

    #[error("待确认卡点 {0} 与当前流水线或工件不一致，请检查原定义和文件")]
    InvalidCheckpoint(String),

    #[error("审批期间节点 {0} 的工件发生变化，请恢复作业并重新审阅")]
    CheckpointChanged(String),

    #[error("节点 {id} 未配置主输出（outputs 为空且无 id 兜底）")]
    NoOutput { id: String },

    #[error("节点执行次数超过上限 {0}（疑似无条件循环）")]
    TooManyNodeRuns(usize),
}

/// 节点执行结果。
pub(super) enum NodeOutcome {
    /// 正常完成。
    Completed { text: String },
    /// 审核打回（reviewer VERDICT: REVISE）：保留完整评审意见落盘后再回跳修订。
    NeedsRevision { text: String, reason: String },
}

/// WorkflowEngine。
pub struct WorkflowEngine {
    pub(super) definition: WorkflowDefinition,
    pub(super) store: ArtifactStore,
    pub(super) provider: Arc<dyn Provider>,
    pub(super) registry: ToolRegistry,
    pub(super) approval: ApprovalGateway,
    pub(super) vault: Option<Arc<Vault>>,
    pub(super) ctx: Ctx,
    pub(super) config: EngineConfig,
    pub(super) goal_mode: bool,
    pub(super) checkpoint_approver: Arc<dyn CheckpointApprover>,
    pub(super) bus: EventBus,
    pub(super) renderer: NodePromptRenderer,
    pub(super) verdict_re: Regex,
}

impl std::fmt::Debug for WorkflowEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkflowEngine")
            .field("workflow", &self.definition.name)
            .field("assignment", &self.store.id())
            .field("phase", &self.store.phase())
            .field("goal_mode", &self.goal_mode)
            .field("vault", &self.vault.is_some())
            .finish()
    }
}

/// 引擎构建器。
pub struct WorkflowEngineBuilder {
    definition: WorkflowDefinition,
    store: ArtifactStore,
    provider: Arc<dyn Provider>,
    registry: ToolRegistry,
    approval: ApprovalGateway,
    vault: Option<Arc<Vault>>,
    ctx: Ctx,
    config: EngineConfig,
    goal_mode: bool,
    checkpoint_approver: Arc<dyn CheckpointApprover>,
    bus: EventBus,
}

impl WorkflowEngine {
    pub fn builder(
        definition: WorkflowDefinition,
        store: ArtifactStore,
        provider: Arc<dyn Provider>,
        config: EngineConfig,
    ) -> WorkflowEngineBuilder {
        WorkflowEngineBuilder {
            definition,
            store,
            provider,
            registry: ToolRegistry::new(),
            approval: ApprovalGateway::builder(Box::new(jojo_kernel::AutoApprove)).build(),
            vault: None,
            ctx: Ctx::new("."),
            config,
            goal_mode: false,
            checkpoint_approver: Arc::new(AutoConfirm),
            bus: EventBus::default(),
        }
    }

    pub fn store(&self) -> &ArtifactStore {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut ArtifactStore {
        &mut self.store
    }

    pub fn bus(&self) -> &EventBus {
        &self.bus
    }
}

impl WorkflowEngineBuilder {
    pub fn registry(mut self, registry: ToolRegistry) -> Self {
        self.registry = registry;
        self
    }

    pub fn approval(mut self, gateway: ApprovalGateway) -> Self {
        self.approval = gateway;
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

    pub fn goal_mode(mut self, goal: bool) -> Self {
        self.goal_mode = goal;
        self
    }

    pub fn checkpoint_approver(mut self, approver: Arc<dyn CheckpointApprover>) -> Self {
        self.checkpoint_approver = approver;
        self
    }

    pub fn bus(mut self, bus: EventBus) -> Self {
        self.bus = bus;
        self
    }

    pub fn build(self) -> WorkflowEngine {
        WorkflowEngine {
            definition: self.definition,
            store: self.store,
            provider: self.provider,
            registry: self.registry,
            approval: self.approval,
            vault: self.vault,
            ctx: self.ctx,
            config: self.config,
            goal_mode: self.goal_mode,
            checkpoint_approver: self.checkpoint_approver,
            bus: self.bus,
            renderer: NodePromptRenderer::new(),
            verdict_re: verdict::compile_verdict_regex(),
        }
    }
}
