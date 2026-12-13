//! WorkflowEngine：节点卡点审批 + goal 模式 + 断点恢复（PLAN.md M2-4）。
//!
//! 执行模型：
//! - 游标（`assignment.json` 的 `cursor`）指向下一个待执行节点——**状态即文件**，
//!   进程被杀后 `open` + `run` 从原处继续（M2-7）；
//! - 每节点 = 一个 [`ReActAgent`]：角色 system prompt + 工具子集 + 审批网关，
//!   agent 的最终回复文本即主输出工件；
//! - reviewer 节点按 VERDICT 协议决定 `loop_to` 打回（受 `max_revisions` 限制）；
//! - 卡点（Q9）：`checkpoint: true` 的节点完成后暂停等人工确认；**goal 模式**
//!   跳过全部卡点，仅保留末节点（归档终检）；
//! - 「永不放行」清单在 ApprovalGateway 里硬拦，任何模式都生效。

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use jojo_kernel::ToolRegistry;
use jojo_kernel::Vault;
use jojo_kernel::approval::ApprovalGateway;
use jojo_kernel::artifact::ArtifactStore;
use jojo_kernel::phase::Phase;
use jojo_kernel::react::{EventBus, ReActAgent, ReActConfig};
use jojo_kernel::tool::Ctx;
use jojo_llm::Provider;
use jojo_tools::truncate_with_marker;
use regex::Regex;

use crate::definition::{NodeDef, Role, WorkflowDefinition};
use crate::prompts::{
    NodePromptData, NodePromptRenderer, REVIEWER_VERDICT_RULES, disclaimer_rule, role_instruction,
};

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

    #[error("节点 {id} 未配置主输出（outputs 为空且无 id 兜底）")]
    NoOutput { id: String },

    #[error("节点执行次数超过上限 {0}（疑似无条件循环）")]
    TooManyNodeRuns(usize),
}

/// 节点执行结果。
enum NodeOutcome {
    /// 正常完成。
    Completed { text: String },
    /// 审核打回（reviewer VERDICT: REVISE）：保留完整评审意见落盘后再回跳修订。
    NeedsRevision { text: String, reason: String },
}

/// WorkflowEngine。
pub struct WorkflowEngine {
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
    renderer: NodePromptRenderer,
    verdict_re: Regex,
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

    /// 从当前游标继续执行，直到完成或暂停。
    pub async fn run(&mut self) -> Result<RunOutcome, EngineError> {
        let mut node_runs = 0usize;
        loop {
            if node_runs >= self.config.max_node_runs {
                return Err(EngineError::TooManyNodeRuns(self.config.max_node_runs));
            }
            node_runs += 1;
            let idx = self.store.meta().cursor as usize;
            if idx >= self.definition.nodes.len() {
                // 收尾：沿合法路径推进到 Archived（容忍打回循环耗尽后从
                // Reviewing/Revising 退出——那相当于「带意见强制通过」）
                let path = self.store.phase().path_to(Phase::Archived).ok_or_else(|| {
                    EngineError::NoPhasePath {
                        from: self.store.phase(),
                        to: Phase::Archived,
                        node: "<end>".into(),
                    }
                })?;
                for event in path {
                    self.store.advance(event)?;
                }
                tracing::info!(assignment = %self.store.id(), "workflow 完成并归档");
                return Ok(RunOutcome::Completed);
            }
            if self.store.is_paused() {
                let node = self.definition.nodes[idx].id.clone();
                tracing::info!(node = %node, "workflow 处于暂停状态（resume 继续）");
                return Ok(RunOutcome::Paused { node });
            }

            let node = self.definition.nodes[idx].clone();
            let outcome = self.run_node(&node).await?;

            // 产出落盘 + 决定下一游标（落盘前展开 Profile 变量，绝不展开 Secret）
            let (next_cursor, artifact, saved_text) = match outcome {
                NodeOutcome::Completed { text } => {
                    if text.trim().is_empty() {
                        return Err(EngineError::EmptyOutput {
                            id: node.id.clone(),
                        });
                    }
                    let final_text = self.prepare_artifact_text(&node.id, &text);
                    let artifact = self.store.save_artifact(
                        node.main_output(),
                        &node.output_ext,
                        &final_text,
                    )?;
                    tracing::info!(
                        node = %node.id,
                        artifact = %artifact.file_name(),
                        chars = final_text.chars().count(),
                        "节点完成，工件已落盘"
                    );
                    (
                        self.next_cursor_after_pass(idx, &node),
                        artifact,
                        final_text,
                    )
                }
                NodeOutcome::NeedsRevision { text, reason } => {
                    // 打回也要先落盘 review 工件，否则 revise 读不到审稿意见！
                    let final_text = self.prepare_artifact_text(&node.id, &text);
                    let artifact = self.store.save_artifact(
                        node.main_output(),
                        &node.output_ext,
                        &final_text,
                    )?;
                    tracing::info!(
                        node = %node.id,
                        artifact = %artifact.file_name(),
                        %reason,
                        "审核打回，意见已落盘"
                    );
                    let next = match &node.loop_to {
                        Some(target) => {
                            let revision = self.store.meta().revision;
                            let cap = node.max_revisions.unwrap_or(0);
                            if revision < cap {
                                self.store.bump_revision()?;
                                self.definition.index_of(target).unwrap() as u32
                            } else {
                                // 打回次数用尽：退出循环——游标移到 loop_to 之后，
                                // 避免 review↔revise 乒乓；工件都在盘上，人工可见。
                                let exit = self.definition.index_of(target).unwrap() + 1;
                                tracing::warn!(
                                    node = %node.id,
                                    revision, cap,
                                    exit,
                                    "打回次数用尽，带审核意见退出修订循环"
                                );
                                exit as u32
                            }
                        }
                        None => idx as u32 + 1, // 无 loop_to 的 reviewer：继续
                    };
                    (next, artifact, final_text)
                }
            };

            // 卡点：正常通过或打回耗尽退出流水线前，按需暂停等人工（goal 模式仅终检前保留）
            if node.checkpoint && self.checkpoint_applies(next_cursor) {
                let summary = self.node_summary(&node, &artifact, &saved_text);
                if !self.checkpoint_approver.confirm(&node, &summary).await {
                    self.store.set_cursor(next_cursor)?;
                    self.store.set_paused(true)?;
                    return Ok(RunOutcome::Paused {
                        node: node.id.clone(),
                    });
                }
            }
            self.store.set_cursor(next_cursor)?;
        }
    }

    /// 节点完成后的下一游标。
    ///
    /// `loop_to` 的语义按角色区分：
    /// - **reviewer**：`loop_to` 指向修订循环体——打回时才进，**通过即跳过**
    ///   （游标移到循环体之后），否则通过后会把 revise 再跑一遍；
    /// - **其他角色**：`loop_to` 是无条件跳转（如 revise → review 复审）；
    /// - 无 `loop_to`：顺序前进。
    fn next_cursor_after_pass(&self, idx: usize, node: &NodeDef) -> u32 {
        match &node.loop_to {
            Some(target) if node.role == Role::Reviewer => {
                (self.definition.index_of(target).unwrap() + 1) as u32
            }
            Some(target) => self.definition.index_of(target).unwrap() as u32,
            None => idx as u32 + 1,
        }
    }

    /// goal 模式下只保留「即将退出流水线归档前」的最后一次卡点（适配 review 跳过尾部 revise 的情况）。
    fn checkpoint_applies(&self, next_cursor: u32) -> bool {
        !self.goal_mode || (next_cursor as usize >= self.definition.nodes.len())
    }

    /// 执行单个节点：阶段推进 → 提示词 → agent → 判定。
    async fn run_node(&mut self, node: &NodeDef) -> Result<NodeOutcome, EngineError> {
        // 1. 阶段推进：沿 BFS 最短路走到节点声明阶段（不可达才报错，不落盘）
        let from = self.store.phase();
        let path = from
            .path_to(node.phase)
            .ok_or_else(|| EngineError::NoPhasePath {
                from,
                to: node.phase,
                node: node.id.clone(),
            })?;
        for event in path {
            self.store.advance(event)?;
        }
        tracing::info!(
            node = %node.id,
            role = %node.role.as_str(),
            phase = %node.phase.as_str(),
            "开始节点"
        );

        // 1. 装配节点工具子集（先于 system prompt 渲染，确保包含 gui 工具）
        let tool_names: Vec<&str> = node.tools.iter().map(String::as_str).collect();
        let mut tools = self.registry.subset(&tool_names);
        // M4-3：GUI 执行模式——额外挂载 computer-use 工具（截图自动落 store）
        if node.gui {
            let gui = jojo_tools::gui_tools(
                jojo_tools::default_screen_capture(),
                jojo_tools::default_input_backend(),
                jojo_tools::default_ui_reader(),
                Some(self.store.screenshots_dir()),
            );
            tools.extend(gui);
            tracing::info!(node = %node.id, "GUI 执行模式：已挂载 computer-use 工具");
        }

        // 2. system prompt（自定义模板按节点 id 独立注册，绝不泄漏到后续节点；不含 inputs_block）
        let system = self.build_system_prompt(node, &tools)?;

        // 3. 输入材料 + 任务消息（inputs 只放在 user_msg，避免 system+user 双份重复）
        let inputs_block = self.build_inputs_block(node);
        let user_msg = format!(
            "## 当前阶段：{}\n\n## 输入材料\n{}\n\n请以「{}」角色执行任务，最终回复即成果全文。",
            node.phase.as_str(),
            inputs_block,
            node.role.as_str(),
        );

        let mut react_cfg = ReActConfig::new(&self.config.model)
            .system_prompt(system)
            .max_steps(self.config.max_steps);
        react_cfg.temperature = self.config.temperature;
        react_cfg.max_tokens = self.config.max_tokens;

        let mut agent_builder = ReActAgent::builder(Arc::clone(&self.provider), react_cfg)
            .tools(tools)
            .approval(self.approval.clone())
            .ctx(self.ctx.clone())
            .bus(self.bus.clone());
        if let Some(vault) = &self.vault {
            agent_builder = agent_builder.vault(Arc::clone(vault));
        }
        let agent = agent_builder.build();

        // 4. 跑
        let started = Instant::now();
        let text = agent.run(&user_msg).await?;
        tracing::info!(
            node = %node.id,
            elapsed_ms = started.elapsed().as_millis() as u64,
            chars = text.chars().count(),
            "agent 回复完成"
        );

        // 5. reviewer 判定
        if node.role == Role::Reviewer
            && let Some(reason) = self.extract_verdict(&text)
        {
            return Ok(NodeOutcome::NeedsRevision { text, reason });
        }
        Ok(NodeOutcome::Completed { text })
    }

    fn build_system_prompt(
        &mut self,
        node: &NodeDef,
        tools: &ToolRegistry,
    ) -> Result<String, EngineError> {
        // 自定义模板按 `node:<id>` 注册，只影响本节点
        let tpl_name = if let Some(path) = &node.prompt {
            let key = format!("node:{}", node.id);
            self.renderer
                .register_file_as(&key, std::path::Path::new(path))
                .map_err(|e| EngineError::Prompt(format!("节点 {} 自定义模板: {e}", node.id)))?;
            key
        } else {
            crate::prompts::NODE_TEMPLATE_NAME.to_string()
        };
        let tools: Vec<jojo_kernel::ToolBrief> = tools
            .schemas()
            .into_iter()
            .map(|s| jojo_kernel::ToolBrief {
                name: s.name,
                description: s.description,
            })
            .collect();
        let mut extra_rules = String::new();
        if node.role == Role::Reviewer {
            extra_rules.push_str(REVIEWER_VERDICT_RULES);
        }
        if self.config.disclaimer {
            extra_rules.push_str(&disclaimer_rule(true));
        }
        if let Some(vault) = &self.vault {
            if !extra_rules.is_empty() {
                extra_rules.push('\n');
            }
            extra_rules.push_str(&vault.prompt_hint(true));
        }
        let data = NodePromptData {
            role: node.role.as_str().to_string(),
            workspace: self.ctx.workspace_root.display().to_string(),
            phase: node.phase.as_str().to_string(),
            tools,
            inputs_block: String::new(),
            instruction: role_instruction(node.role).to_string(),
            extra_rules,
            output_name: node.main_output().to_string(),
        };
        self.renderer
            .render_named(&tpl_name, &data)
            .map_err(|e| EngineError::Prompt(format!("节点 {}: {e}", node.id)))
    }

    /// 组装输入材料块（`assignment` 特指原始需求）。
    fn build_inputs_block(&self, node: &NodeDef) -> String {
        let mut block = String::new();
        for name in &node.inputs {
            if name == "assignment" {
                block.push_str(&format!(
                    "### 原始需求（assignment）\n{}\n\n",
                    truncate_with_marker(&self.store.meta().source, self.config.input_char_limit)
                ));
                continue;
            }
            match self.store.latest(name) {
                Some((artifact, text)) => {
                    // 下游节点（如 review/revise）回读已展开的工件前，先折回脱敏占位符，
                    // 确保整条流水线 LLM 侧始终零明文。
                    let safe_text = match &self.vault {
                        Some(vault) => vault.redact_text(&text),
                        None => text,
                    };
                    block.push_str(&format!(
                        "### {name}（{}）\n{}\n\n",
                        artifact.file_name(),
                        truncate_with_marker(&safe_text, self.config.input_char_limit)
                    ));
                }
                None => {
                    block.push_str(&format!("### {name}\n（缺失：尚无该工件）\n\n"));
                }
            }
        }
        if block.is_empty() {
            "（无输入材料）".to_string()
        } else {
            block
        }
    }

    /// 工件落盘前展开 `Profile` 变量（`Secret` 严禁展开并打告警）。
    fn prepare_artifact_text(&self, node_id: &str, text: &str) -> String {
        let Some(vault) = &self.vault else {
            return text.to_string();
        };
        let res = vault.hydrate_artifact_text(text);
        if !res.blocked_secrets.is_empty() {
            tracing::warn!(
                node = %node_id,
                secrets = ?res.blocked_secrets,
                "工件包含 secret 级 Vault 占位符，已阻止展开以防明文落盘进 git"
            );
        }
        if !res.unknown_keys.is_empty() {
            tracing::warn!(
                node = %node_id,
                keys = ?res.unknown_keys,
                "工件包含未知 Vault 占位符，已原样保留"
            );
        }
        res.text
    }

    /// 卡点确认时展示的摘要（S1：工件清单 + 头部摘要）。
    fn node_summary(
        &self,
        node: &NodeDef,
        artifact: &jojo_kernel::ArtifactRef,
        text: &str,
    ) -> String {
        let head: String = text.chars().take(300).collect();
        format!(
            "节点 {}（{}）完成\n产出工件：{}\n字数：{}\n\n预览：\n{}",
            node.id,
            node.role.as_str(),
            artifact.file_name(),
            text.chars().count(),
            head,
        )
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
            verdict_re: Regex::new(r"(?m)^\s*VERDICT:\s*(PASS|REVISE)(?::\s*(.+))?\s*$")
                .expect("VERDICT 正则编译失败"),
        }
    }
}

impl WorkflowEngine {
    /// 从回复文本提取打回原因（`Some` = 需要打回）。
    fn extract_verdict(&self, text: &str) -> Option<String> {
        let caps = self.verdict_re.captures(text)?;
        if caps.get(1)?.as_str() == "REVISE" {
            Some(
                caps.get(2)
                    .map(|m| m.as_str().to_string())
                    .unwrap_or_else(|| "未说明原因".into()),
            )
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jojo_kernel::artifact::ArtifactStore;
    use jojo_kernel::react::AgentEvent;
    use jojo_kernel::{AutoApprove, Phase};
    use jojo_llm::{MockProvider, MockReply, ToolCall};
    use jojo_tools::ShellBackend;

    fn scripted(script: Vec<MockReply>) -> Arc<MockProvider> {
        Arc::new(MockProvider::with_script("mock", script))
    }

    fn call(id: &str, name: &str, args: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: args.into(),
        }
    }

    /// 三节点流水线：analyze → review(loop_to: revise, cap 1) → revise(loop_to: review)。
    /// 首节点必须是 Analyzing（Draft 的唯一合法出口）。
    fn loop_def() -> WorkflowDefinition {
        WorkflowDefinition::from_yaml(
            r#"
name: mini
nodes:
  - id: analyze
    role: solver
    phase: analyzing
    tools: []
    inputs: [assignment]
    outputs: [draft]
  - id: review
    role: reviewer
    phase: reviewing
    tools: []
    inputs: [draft]
    outputs: [review]
    loop_to: revise
    max_revisions: 1
  - id: revise
    role: solver
    phase: revising
    tools: []
    inputs: [draft, review]
    outputs: [draft]
    loop_to: review
"#,
        )
        .unwrap()
    }

    fn engine(
        def: WorkflowDefinition,
        store: ArtifactStore,
        provider: Arc<MockProvider>,
        goal: bool,
        approver: Arc<dyn CheckpointApprover>,
    ) -> WorkflowEngine {
        WorkflowEngine::builder(
            def,
            store,
            provider,
            EngineConfig::new("mock-model").max_steps(4),
        )
        .registry(jojo_tools::default_registry(ShellBackend::GitBash))
        .approval(ApprovalGateway::builder(Box::new(AutoApprove)).build())
        .goal_mode(goal)
        .checkpoint_approver(approver)
        .build()
    }

    fn ws() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        (dir, path)
    }

    #[tokio::test]
    async fn runs_pipeline_and_archives() {
        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw1", "作业", "证明勾股定理").unwrap();
        let provider = scripted(vec![
            MockReply::Text("证明：a²+b²=c²".into()),
            MockReply::Text("检查完毕，格式完整。\nVERDICT: PASS".into()),
        ]);
        let mut eng = engine(loop_def(), store, provider, false, Arc::new(AutoConfirm));
        let outcome = eng.run().await.unwrap();
        assert_eq!(outcome, RunOutcome::Completed);
        assert_eq!(eng.store().phase(), Phase::Archived);
        let (_, draft) = eng.store().latest("draft").unwrap();
        assert_eq!(draft, "证明：a²+b²=c²");
        let (_, review) = eng.store().latest("review").unwrap();
        assert!(review.contains("VERDICT: PASS"));
    }

    #[tokio::test]
    async fn review_rejection_loops_then_exits_on_cap() {
        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
        // analyze 一稿 → review 打回 → revise 二稿 → review 再打回（用尽上限）→ 退出循环归档
        let provider = scripted(vec![
            MockReply::Text("草稿一".into()),
            MockReply::Text("不行\nVERDICT: REVISE: 缺引用".into()),
            MockReply::Text("草稿二".into()),
            MockReply::Text("还不行\nVERDICT: REVISE: 还缺".into()),
            MockReply::Text("草稿三".into()),
        ]);
        let mut eng = engine(loop_def(), store, provider, false, Arc::new(AutoConfirm));
        let outcome = eng.run().await.unwrap();
        assert_eq!(outcome, RunOutcome::Completed);
        assert_eq!(eng.store().phase(), Phase::Archived);
        // 两版 draft（初稿 + 一次修订）；正式打回 1 次（上限 1）
        assert_eq!(eng.store().versions("draft").len(), 2);
        assert_eq!(eng.store().meta().revision, 1);
        // 第三稿不应被产出（循环已退出）
        let (_, latest) = eng.store().latest("draft").unwrap();
        assert_eq!(latest, "草稿二");
    }

    #[tokio::test]
    async fn checkpoint_pauses_and_resume_completes() {
        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
        let def = WorkflowDefinition::from_yaml(
            r#"
name: cp
nodes:
  - id: analyze
    role: solver
    phase: analyzing
    inputs: [assignment]
    outputs: [draft]
    checkpoint: true
  - id: review
    role: reviewer
    phase: reviewing
    inputs: [draft]
    outputs: [review]
"#,
        )
        .unwrap();
        let provider = scripted(vec![
            MockReply::Text("草稿".into()),
            MockReply::Text("OK\nVERDICT: PASS".into()),
        ]);
        // 第一段：卡点拒绝 → 暂停
        let mut eng = engine(
            def.clone(),
            store,
            provider.clone(),
            false,
            Arc::new(AutoDecline),
        );
        let outcome = eng.run().await.unwrap();
        assert_eq!(
            outcome,
            RunOutcome::Paused {
                node: "analyze".into()
            }
        );
        assert!(eng.store().is_paused());
        assert_eq!(eng.store().meta().cursor, 1, "游标应指向下一节点");
        assert_eq!(eng.store().phase(), Phase::Analyzing);

        // 模拟进程重启：重开 store，装配新引擎，恢复暂停
        drop(eng);
        let reopened = ArtifactStore::open(&ws, "hw1").unwrap();
        assert!(reopened.is_paused());
        let mut eng2 = engine(def, reopened, provider, false, Arc::new(AutoConfirm));
        eng2.store_mut().set_paused(false).unwrap();
        let outcome = eng2.run().await.unwrap();
        assert_eq!(outcome, RunOutcome::Completed);
        assert_eq!(eng2.store().phase(), Phase::Archived);
    }

    #[tokio::test]
    async fn goal_mode_skips_nonfinal_checkpoints() {
        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
        let def = WorkflowDefinition::from_yaml(
            r#"
name: goal
nodes:
  - id: analyze
    role: solver
    phase: analyzing
    inputs: [assignment]
    outputs: [draft]
    checkpoint: true
  - id: archive
    role: archivist
    phase: awaiting_approval
    inputs: [draft]
    outputs: [report]
    checkpoint: true
"#,
        )
        .unwrap();
        let provider = scripted(vec![
            MockReply::Text("草稿".into()),
            MockReply::Text("报告".into()),
        ]);
        // goal 模式 + AutoDecline：非末卡点被跳过，末卡点（归档）仍拦住
        let mut eng = engine(def, store, provider, true, Arc::new(AutoDecline));
        let outcome = eng.run().await.unwrap();
        assert_eq!(
            outcome,
            RunOutcome::Paused {
                node: "archive".into()
            }
        );
        assert_eq!(eng.store().phase(), Phase::AwaitingApproval);
    }

    #[tokio::test]
    async fn agent_tools_run_inside_node() {
        let (_g, ws) = ws();
        std::fs::write(ws.join("brief.txt"), "作业：简述牛顿第一定律").unwrap();
        let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
        let def = WorkflowDefinition::from_yaml(
            r#"
name: tools
nodes:
  - id: analyze
    role: analyst
    phase: analyzing
    tools: [read]
    inputs: [assignment]
    outputs: [analysis]
"#,
        )
        .unwrap();
        let provider = scripted(vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![call("c1", "read", r#"{"path":"brief.txt"}"#)],
            },
            MockReply::Text("分析：惯性定律".into()),
        ]);
        let mut eng = engine(def, store, provider, false, Arc::new(AutoConfirm));
        let outcome = eng.run().await.unwrap();
        assert_eq!(outcome, RunOutcome::Completed);
        let (_, analysis) = eng.store().latest("analysis").unwrap();
        assert_eq!(analysis, "分析：惯性定律");
    }

    #[tokio::test]
    async fn empty_output_is_error() {
        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
        let provider = scripted(vec![MockReply::Text("   ".into())]);
        let mut eng = engine(loop_def(), store, provider, false, Arc::new(AutoConfirm));
        let err = eng.run().await.unwrap_err();
        assert!(
            matches!(err, EngineError::EmptyOutput { .. }),
            "实际 {err:?}"
        );
    }

    #[tokio::test]
    async fn unreachable_phase_is_error() {
        let (_g, ws) = ws();
        let mut store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
        // 已归档的作业无法再跑任何节点（Archived 是终态）
        store.set_phase(Phase::Archived).unwrap();
        let def = WorkflowDefinition::from_yaml(
            r#"
name: after-archive
nodes:
  - id: analyze
    role: analyst
    phase: analyzing
    inputs: [assignment]
    outputs: [m]
"#,
        )
        .unwrap();
        let provider = scripted(vec![MockReply::Text("x".into())]);
        let mut eng = engine(def, store, provider, false, Arc::new(AutoConfirm));
        let err = eng.run().await.unwrap_err();
        assert!(
            matches!(err, EngineError::NoPhasePath { .. }),
            "实际 {err:?}"
        );
        assert_eq!(eng.store().phase(), Phase::Archived);
    }

    #[tokio::test]
    async fn skipped_phases_are_auto_advanced() {
        // 自定义两节点流水线（analyze → review）跳过中间阶段：引擎沿 BFS 路径推进
        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
        let def = WorkflowDefinition::from_yaml(
            r#"
name: skip
nodes:
  - id: analyze
    role: solver
    phase: analyzing
    inputs: [assignment]
    outputs: [draft]
  - id: review
    role: reviewer
    phase: reviewing
    inputs: [draft]
    outputs: [review]
"#,
        )
        .unwrap();
        let provider = scripted(vec![
            MockReply::Text("草稿".into()),
            MockReply::Text(
                "OK
VERDICT: PASS"
                    .into(),
            ),
        ]);
        let mut eng = engine(def, store, provider, false, Arc::new(AutoConfirm));
        assert_eq!(eng.run().await.unwrap(), RunOutcome::Completed);
        assert_eq!(eng.store().phase(), Phase::Archived);
    }

    #[tokio::test]
    async fn missing_input_is_marked_not_fatal() {
        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
        let def = WorkflowDefinition::from_yaml(
            r#"
name: miss
nodes:
  - id: analyze
    role: analyst
    phase: analyzing
    inputs: [assignment, ghost]
    outputs: [analysis]
"#,
        )
        .unwrap();
        let provider = scripted(vec![MockReply::Text("分析".into())]);
        let mut eng = engine(def, store, provider, false, Arc::new(AutoConfirm));
        // 缺失工件只在提示词里标注，不阻断
        assert_eq!(eng.run().await.unwrap(), RunOutcome::Completed);
    }

    #[tokio::test]
    async fn events_flow_to_bus() {
        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
        let bus = EventBus::new(64);
        let mut rx = bus.subscribe();
        let provider = scripted(vec![MockReply::Text("草稿".into())]);
        let def = WorkflowDefinition::from_yaml(
            r#"
name: bus
nodes:
  - id: analyze
    role: solver
    phase: analyzing
    inputs: [assignment]
    outputs: [draft]
"#,
        )
        .unwrap();
        let mut eng =
            WorkflowEngine::builder(def, store, provider, EngineConfig::new("m").max_steps(2))
                .bus(bus.clone())
                .build();
        eng.run().await.unwrap();
        let mut tokens = String::new();
        let mut finished = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                AgentEvent::Token(t) => tokens.push_str(&t),
                AgentEvent::Finished { .. } => finished = true,
                _ => {}
            }
        }
        assert_eq!(tokens, "草稿");
        assert!(finished);
    }

    #[tokio::test]
    async fn unconditional_self_loop_hits_guard() {
        // 自定义定义里的无条件自循环 → 节点执行次数硬上限拦下
        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
        let def = WorkflowDefinition::from_yaml(
            r#"
name: selfloop
nodes:
  - id: a
    role: solver
    phase: analyzing
    inputs: [assignment]
    outputs: [draft]
    loop_to: a
"#,
        )
        .unwrap();
        let provider = scripted(vec![MockReply::Text("x".into())]);
        let mut eng = WorkflowEngine::builder(
            def,
            store,
            provider,
            EngineConfig::new("m").max_steps(2).max_node_runs(5),
        )
        .build();
        let err = eng.run().await.unwrap_err();
        assert!(
            matches!(err, EngineError::TooManyNodeRuns(5)),
            "实际 {err:?}"
        );
    }

    /// 等文件出现（轮询，最多 5 秒）。
    async fn wait_for_file(path: &std::path::Path, timeout_ms: u64) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        while std::time::Instant::now() < deadline {
            if path.exists() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        false
    }

    #[tokio::test]
    async fn kill_mid_run_then_resume_from_disk() {
        // M2-7：进程在任意点被杀 → 状态全在文件上 → 重开 store 恢复续跑。
        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
        let def = WorkflowDefinition::from_yaml(
            r#"
name: kill
nodes:
  - id: analyze
    role: solver
    phase: analyzing
    inputs: [assignment]
    outputs: [draft]
  - id: review
    role: reviewer
    phase: reviewing
    inputs: [draft]
    outputs: [review]
  - id: archive
    role: archivist
    phase: awaiting_approval
    inputs: [draft, review]
    outputs: [report]
"#,
        )
        .unwrap();
        // 慢速 mock：拉宽「正在跑」窗口，让 abort 能落在节点间隙之外
        let provider = Arc::new(
            MockProvider::with_script(
                "mock",
                vec![
                    MockReply::Text("分析结论".into()),
                    MockReply::Text(
                        "审核通过
VERDICT: PASS"
                            .into(),
                    ),
                    MockReply::Text("最终报告".into()),
                ],
            )
            .chunk_delay(std::time::Duration::from_millis(30)),
        );

        let mut eng = engine(
            def.clone(),
            store,
            provider.clone(),
            false,
            Arc::new(AutoConfirm),
        );
        let handle = tokio::spawn(async move { eng.run().await });

        // 等第一个工件落盘 → 此时引擎可能已在跑后续节点 → abort（模拟 kill -9）
        let artifacts_dir = ws.join(".jojo/assignments/hw1/artifacts");
        assert!(
            wait_for_file(&artifacts_dir.join("01-draft.md"), 5000).await,
            "第一个工件应落盘"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        handle.abort();
        let _ = handle.await;

        // ---- 从磁盘恢复：验证状态自洽 ----
        let reopened = ArtifactStore::open(&ws, "hw1").unwrap();
        let cursor = reopened.meta().cursor;
        let phase = reopened.phase();
        // 游标与阶段一致：每个已执行节点对应一次阶段推进
        let expected_phase =
            [Phase::Analyzing, Phase::Reviewing, Phase::AwaitingApproval][cursor.min(2) as usize];
        assert_eq!(
            phase, expected_phase,
            "游标 {cursor} 应对应阶段 {expected_phase:?}"
        );
        // 工件文件全部可解析、无 tmp 残留
        for a in reopened.list() {
            assert!(a.seq >= 1 && a.version >= 1);
        }
        let leftovers: Vec<_> = std::fs::read_dir(&artifacts_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "原子写不应留 tmp: {leftovers:?}");

        // ---- 恢复续跑（新引擎 = 新进程）→ 必须完成 ----
        let mut eng2 = engine(def, reopened, provider, false, Arc::new(AutoConfirm));
        let outcome = eng2.run().await.unwrap();
        assert_eq!(outcome, RunOutcome::Completed);
        assert_eq!(eng2.store().phase(), Phase::Archived);
        // 三个工件都在（draft 至少一版）
        assert!(eng2.store().latest("draft").is_some());
        assert!(eng2.store().latest("review").is_some());
        assert!(eng2.store().latest("report").is_some());
    }

    #[test]
    fn verdict_extraction() {
        let re = Regex::new(r"(?m)^\s*VERDICT:\s*(PASS|REVISE)(?::\s*(.+))?\s*$").unwrap();
        let extract = |text: &str| -> Option<String> {
            let caps = re.captures(text)?;
            if caps.get(1)?.as_str() == "REVISE" {
                Some(
                    caps.get(2)
                        .map(|m| m.as_str().to_string())
                        .unwrap_or_else(|| "未说明原因".into()),
                )
            } else {
                None
            }
        };
        assert_eq!(extract("一切正常\nVERDICT: PASS"), None);
        assert_eq!(
            extract("有问题\nVERDICT: REVISE: 缺引用"),
            Some("缺引用".into())
        );
        assert_eq!(extract("VERDICT: REVISE"), Some("未说明原因".into()));
        assert_eq!(extract("没有判定行"), None);
        // 大小写敏感：协议要求大写
        assert_eq!(extract("verdict: pass"), None);
    }

    #[tokio::test]
    async fn review_rejection_saves_review_artifact_and_revise_sees_it() {
        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw1", "作业", "任务内容").unwrap();
        let seen_requests = Arc::new(std::sync::Mutex::new(Vec::<jojo_llm::ChatRequest>::new()));
        struct RecordProvider {
            seen: Arc<std::sync::Mutex<Vec<jojo_llm::ChatRequest>>>,
            replies: std::sync::Mutex<std::collections::VecDeque<String>>,
        }
        #[async_trait]
        impl Provider for RecordProvider {
            fn name(&self) -> &str {
                "rec"
            }
            async fn complete(
                &self,
                req: &jojo_llm::ChatRequest,
            ) -> Result<jojo_llm::ChatResponse, jojo_llm::LlmError> {
                self.seen.lock().unwrap().push(req.clone());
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
                req: &jojo_llm::ChatRequest,
            ) -> Result<jojo_llm::ChatStream, jojo_llm::LlmError> {
                let r = self.complete(req).await?;
                Ok(Box::pin(futures::stream::iter(vec![
                    Ok(jojo_llm::StreamEvent::Delta(r.content)),
                    Ok(jojo_llm::StreamEvent::Done {
                        finish_reason: Some("stop".into()),
                    }),
                ])))
            }
        }

        let provider = Arc::new(RecordProvider {
            seen: seen_requests.clone(),
            replies: std::sync::Mutex::new(
                [
                    "初稿内容".to_string(),
                    "需要补充实验数据\nVERDICT: REVISE: 缺实验数据".to_string(),
                    "修订版二稿".to_string(),
                    "已补充\nVERDICT: PASS".to_string(),
                ]
                .into(),
            ),
        });
        let mut eng = WorkflowEngine::builder(
            loop_def(),
            store,
            provider,
            EngineConfig::new("m").max_steps(2),
        )
        .build();
        let outcome = eng.run().await.unwrap();
        assert_eq!(outcome, RunOutcome::Completed);

        // 1. review 工件已落盘 2 版（打回一次 + 通过一次）
        assert_eq!(eng.store().versions("review").len(), 2);
        // 2. revise 节点的 user 消息收到了第一次的评审意见，且 system 消息未重复输入材料
        let seen = seen_requests.lock().unwrap();
        assert_eq!(seen.len(), 4);
        let revise_sys = &seen[2].messages[0].content;
        let revise_user = &seen[2].messages[1].content;
        assert!(revise_user.contains("需要补充实验数据"));
        assert!(!revise_sys.contains("需要补充实验数据"));
        assert!(!revise_sys.contains("初稿内容"));
    }

    #[tokio::test]
    async fn default_pipeline_runs_in_three_calls_with_goal_mode() {
        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw1", "作业", "证明勾股定理").unwrap();
        let def = crate::default_definition().unwrap();
        // goal 模式 + AutoDecline：跳过 plan 卡点，在 review（终检前）暂停
        let provider = scripted(vec![
            MockReply::Text("1. 列出直角三角形边长关系".into()),
            MockReply::Text("# 证明\na^2+b^2=c^2".into()),
            MockReply::Text("完整清晰\nVERDICT: PASS".into()),
        ]);
        let mut eng = engine(
            def.clone(),
            store,
            provider.clone(),
            true,
            Arc::new(AutoDecline),
        );
        let outcome = eng.run().await.unwrap();
        assert_eq!(
            outcome,
            RunOutcome::Paused {
                node: "review".into()
            }
        );

        // 确认归档后直接完成
        let reopened = ArtifactStore::open(&ws, "hw1").unwrap();
        let mut eng2 = engine(def, reopened, provider, true, Arc::new(AutoConfirm));
        eng2.store_mut().set_paused(false).unwrap();
        assert_eq!(eng2.run().await.unwrap(), RunOutcome::Completed);
        assert_eq!(eng2.store().phase(), Phase::Archived);
        assert!(eng2.store().latest("plan").is_some());
        assert!(eng2.store().latest("report").is_some());
        assert!(eng2.store().latest("review").is_some());
    }

    #[tokio::test]
    async fn fast_pipeline_completes_in_one_call() {
        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw1", "作业", "快速解题").unwrap();
        let def = crate::fast_definition().unwrap();
        let provider = scripted(vec![MockReply::Text("# 最终报告\n答案是42".into())]);
        let mut eng = engine(def, store, provider, true, Arc::new(AutoConfirm));
        assert_eq!(eng.run().await.unwrap(), RunOutcome::Completed);
        let (_, report) = eng.store().latest("report").unwrap();
        assert_eq!(report, "# 最终报告\n答案是42");
    }

    #[tokio::test]
    async fn vault_expands_profile_in_artifact_blocks_secret_and_redacts_for_reviewer() {
        use jojo_kernel::VaultEntry;
        use std::sync::Mutex;

        let (_g, ws) = ws();
        let store = ArtifactStore::init(&ws, "hw-vault", "实验报告", "写报告封面").unwrap();
        let def = crate::default_definition().unwrap();

        let vault = Arc::new(
            Vault::in_memory([
                VaultEntry::profile("student.name", "张小明").with_description("姓名"),
                VaultEntry::profile("student.id", "2024001234").with_description("学号"),
                VaultEntry::secret("site.oj.password", "NeverWriteToArtifact!99"),
            ])
            .unwrap(),
        );

        let seen_requests = Arc::new(Mutex::new(Vec::<jojo_llm::ChatRequest>::new()));
        struct CapturingProvider {
            seen: Arc<Mutex<Vec<jojo_llm::ChatRequest>>>,
            replies: Mutex<std::collections::VecDeque<String>>,
        }
        #[async_trait]
        impl Provider for CapturingProvider {
            fn name(&self) -> &str {
                "cap"
            }
            async fn complete(
                &self,
                req: &jojo_llm::ChatRequest,
            ) -> Result<jojo_llm::ChatResponse, jojo_llm::LlmError> {
                self.seen.lock().unwrap().push(req.clone());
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
                req: &jojo_llm::ChatRequest,
            ) -> Result<jojo_llm::ChatStream, jojo_llm::LlmError> {
                let r = self.complete(req).await?;
                Ok(Box::pin(futures::stream::iter(vec![
                    Ok(jojo_llm::StreamEvent::Delta(r.content)),
                    Ok(jojo_llm::StreamEvent::Done {
                        finish_reason: r.finish_reason,
                    }),
                ])))
            }
        }

        let provider = Arc::new(CapturingProvider {
            seen: seen_requests.clone(),
            replies: Mutex::new(
                [
                    "1. 填写封面并完成实验".to_string(),
                    "# 实验报告\n姓名：{{vault:student.name}}\n学号：{{vault:student.id}}\n误写密码：{{vault:site.oj.password}}".to_string(),
                    "格式完整\nVERDICT: PASS".to_string(),
                ]
                .into(),
            ),
        });

        let mut eng = WorkflowEngine::builder(def, store, provider, EngineConfig::new("m"))
            .registry(jojo_tools::default_registry_with_vault(
                jojo_tools::ShellBackend::GitBash,
                vault.clone(),
            ))
            .vault(vault)
            .goal_mode(true)
            .checkpoint_approver(Arc::new(AutoConfirm))
            .build();

        assert_eq!(eng.run().await.unwrap(), RunOutcome::Completed);

        // 1. 落盘的 report 工件自动展开了 profile，但绝不展开 secret
        let (_, report) = eng.store().latest("report").unwrap();
        assert!(report.contains("姓名：张小明"));
        assert!(report.contains("学号：2024001234"));
        assert!(report.contains("{{vault:site.oj.password}}"));
        assert!(!report.contains("NeverWriteToArtifact!99"));

        // 2. review 节点收到的输入已反向脱敏（LLM 全程不见真名/学号），且系统提示含豁免说明
        let seen = seen_requests.lock().unwrap();
        assert_eq!(seen.len(), 3);
        let review_sys = &seen[2].messages[0].content;
        let review_user = &seen[2].messages[1].content;
        assert!(review_sys.contains("不属于未完成占位符"));
        assert!(review_user.contains("{{vault:student.name}}"));
        assert!(review_user.contains("{{vault:student.id}}"));
        assert!(!review_user.contains("张小明"));
        assert!(!review_user.contains("2024001234"));
    }
}
