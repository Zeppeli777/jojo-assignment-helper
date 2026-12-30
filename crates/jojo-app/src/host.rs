//! Host：前端共享的装配层。
//!
//! CLI / TUI / GUI 都只做两件事：**收集输入**、**展示输出**；中间这些装配
//! （provider 选型、工具注册表、审批网关、引擎参数、会话对象）全部在这里，
//! 写一次，三个前端共用。
//!
//! 桌面端与 Host 同进程直连。REST / WebSocket 由 jojo-server 消费同一装配和事件。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use jojo_kernel::approval::{ApprovalGateway, Approver, AuditLog};
use jojo_kernel::artifact::{ArtifactStore, AssignmentMeta};
use jojo_kernel::react::{EventBus, ReActAgent, ReActConfig};
use jojo_kernel::tool::Ctx;
use jojo_kernel::{ToolRegistry, Vault};
use jojo_llm::{MockProvider, Provider};
use jojo_mastery::{CoachIO, FeynmanSession, MasteryConfig};
use jojo_tools::ComputerUseConfig;
use jojo_tools::teach::{TeachIO, TeachSession};
use jojo_workflow::{
    CheckpointApprover, EngineConfig, WorkflowDefinition, WorkflowEngine, default_definition,
    fast_definition,
};

use crate::{Config, build_provider};

/// 引擎装配选项。
pub struct EngineOptions {
    /// goal 模式（Q9）：只保留归档终检。
    pub goal: bool,
    /// 节点内 ReAct 最大步数。
    pub max_steps: usize,
    pub checkpoint: Arc<dyn CheckpointApprover>,
}

impl EngineOptions {
    pub fn new(checkpoint: Arc<dyn CheckpointApprover>) -> Self {
        Self {
            goal: false,
            max_steps: 12,
            checkpoint,
        }
    }

    pub fn goal(mut self, goal: bool) -> Self {
        self.goal = goal;
        self
    }
}

/// 教学会话选项。
pub struct TeachOptions {
    /// 单步演示的最大视觉回路步数（None = 默认 20）。
    pub max_demo_steps: Option<usize>,
    /// 截图是否加教学标注。
    pub annotate: bool,
}

impl Default for TeachOptions {
    fn default() -> Self {
        Self {
            max_demo_steps: None,
            annotate: true,
        }
    }
}

/// 前端共享的装配入口。
#[derive(Debug, Clone)]
pub struct Host {
    config: Config,
    workspace: PathBuf,
    vault: Arc<Vault>,
    mock: Option<Arc<MockProvider>>,
}

impl Host {
    pub fn new(config: Config, workspace: impl Into<PathBuf>) -> Self {
        let vault = match Vault::open_default_or_empty() {
            Ok(v) => Arc::new(v),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "加载默认 Vault 失败，本次降级为空库（可运行 `jojo vault check` 排查）"
                );
                Arc::new(Vault::empty())
            }
        };
        Self {
            config,
            workspace: workspace.into(),
            vault,
            mock: None,
        }
    }

    /// 隔离的离线装配。不会读取用户配置或凭据库，所有阶段共用一份脚本。
    pub fn offline(workspace: impl Into<PathBuf>, mock: MockProvider) -> Self {
        Self {
            config: Config {
                model: Some("offline".into()),
                ..Default::default()
            },
            workspace: workspace.into(),
            vault: Arc::new(Vault::empty()),
            mock: Some(Arc::new(mock)),
        }
    }

    /// 注入自定义 [`Vault`]（测试或自定义加密路径用）。
    pub fn with_vault(mut self, vault: Arc<Vault>) -> Self {
        self.vault = vault;
        self
    }

    /// 本机看板不继承命令行自动批准、外部模型或个人凭据。保留已注入的离线脚本。
    pub fn for_offline_dashboard(self) -> Self {
        let mut host = Self::offline(self.workspace, MockProvider::new("mock"));
        if let Some(mock) = self.mock {
            host.mock = Some(mock);
        }
        host.config.workflow = self.config.workflow;
        host
    }

    /// 当前挂载的本地脱敏变量库句柄。
    pub fn vault(&self) -> Arc<Vault> {
        Arc::clone(&self.vault)
    }

    /// 以当前目录为工作区。
    pub fn from_cwd(config: Config) -> Result<Self> {
        let workspace = std::env::current_dir().context("取当前目录失败")?;
        Ok(Self::new(config, workspace))
    }

    /// 优先使用配置中的 `workspace` 目录（若已存在），否则回退到当前目录。
    pub fn from_config_or_cwd(config: Config) -> Result<Self> {
        if let Some(ws) = config.workspace_path() {
            if ws.is_dir() {
                return Ok(Self::new(config, ws));
            }
            tracing::warn!(
                path = %ws.display(),
                "配置的工作区目录不存在，回退到当前目录"
            );
        }
        Self::from_cwd(config)
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// 以新的配置和工作区重建 `Host`，复用当前 `Vault` 句柄并退出离线 mock 模式。
    pub fn reconfigured(&self, config: Config, workspace: PathBuf) -> Self {
        Self {
            config,
            workspace,
            vault: Arc::clone(&self.vault),
            mock: None,
        }
    }

    /// 重新装配时优先采用配置中有效的工作区。离线脚本不读取真实配置、密钥或凭据库。
    pub fn reloaded(&self) -> Self {
        if self.mock.is_some() {
            self.clone()
        } else {
            let config = Config::load();
            let workspace = config
                .workspace_path()
                .filter(|p| p.is_dir())
                .unwrap_or_else(|| self.workspace.clone());
            Self::new(config, workspace)
        }
    }

    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    /// 模型名（日志/UI 展示用）。
    pub fn model(&self) -> String {
        self.config.model_or_default()
    }

    /// 当前 provider 名称。
    pub fn provider_name(&self) -> &str {
        self.config.provider_name()
    }

    /// 构造 provider（对话/流水线通用，无打字机延迟）。
    pub fn provider(&self) -> Result<Arc<dyn Provider>> {
        self.streaming_provider(0)
    }

    /// 构造 provider（CLI 打字机效果用）。
    pub fn streaming_provider(&self, chunk_delay_ms: u64) -> Result<Arc<dyn Provider>> {
        if let Some(mock) = &self.mock {
            return Ok(mock.clone());
        }
        build_provider(&self.config, chunk_delay_ms)
    }

    /// 内置工具全表（shell 后端按配置，自动挂载 `vault_list`）。
    pub fn tools(&self) -> ToolRegistry {
        jojo_tools::default_registry_with_vault(self.config.shell_backend(), self.vault())
    }

    /// 工具集的 schema 文本（system prompt 用；自动附带脱敏变量库指引，绝不含明文）。
    pub fn system_prompt_for_tools(&self, registry: &ToolRegistry, max_steps: usize) -> String {
        jojo_kernel::build_react_system_prompt_with_vault(
            registry,
            &self.workspace.display().to_string(),
            max_steps,
            &self.vault,
        )
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "system prompt 渲染失败，用默认");
            String::new()
        })
    }

    /// 审批网关：审批器由前端提供（配置了 `auto_approve` 时用 AutoApprove，黑名单仍硬拦）。
    pub fn approval_gateway(
        &self,
        approver: Box<dyn Approver>,
        store: &ArtifactStore,
        bus: &EventBus,
    ) -> Result<ApprovalGateway> {
        let audit = AuditLog::file(store.audit_path()).context("打开 audit log 失败")?;
        let effective: Box<dyn Approver> = if self.config.auto_approve() {
            Box::new(jojo_kernel::AutoApprove)
        } else {
            approver
        };
        Ok(ApprovalGateway::builder(effective)
            .audit(audit)
            .events(bus.sender())
            .build())
    }

    /// 装配 ReAct agent（chat/ask/tui/gui 场景）。
    pub fn chat_agent(
        &self,
        provider: Arc<dyn Provider>,
        system_prompt: String,
        tools: ToolRegistry,
        approver: Box<dyn Approver>,
        bus: EventBus,
    ) -> Result<ReActAgent> {
        let config = ReActConfig::new(self.model())
            .system_prompt(system_prompt)
            .max_steps(12);
        self.chat_agent_with_config(provider, config, tools, approver, bus)
    }

    /// 装配 ReAct agent（允许自定义 `ReActConfig` 的 temperature / max_tokens / max_steps）。
    pub fn chat_agent_with_config(
        &self,
        provider: Arc<dyn Provider>,
        config: ReActConfig,
        tools: ToolRegistry,
        approver: Box<dyn Approver>,
        bus: EventBus,
    ) -> Result<ReActAgent> {
        let jojo_dir = self.workspace.join(".jojo");
        let audit = std::fs::create_dir_all(&jojo_dir)
            .ok()
            .and_then(|()| AuditLog::file(jojo_dir.join("audit.log")).ok())
            .unwrap_or_else(AuditLog::memory);
        let effective: Box<dyn Approver> = if self.config.auto_approve() {
            Box::new(jojo_kernel::AutoApprove)
        } else {
            approver
        };
        let gateway = ApprovalGateway::builder(effective)
            .audit(audit)
            .events(bus.sender())
            .build();
        Ok(ReActAgent::builder(provider, config)
            .tools(tools)
            .approval(gateway)
            .vault(self.vault())
            .ctx(Ctx::new(&self.workspace))
            .bus(bus)
            .build())
    }

    /// 解析 workflow 定义：配置里的 `workflow` > 内置默认流水线。
    pub fn load_workflow(&self) -> Result<WorkflowDefinition> {
        match self.config.workflow_path() {
            Some(path) => Ok(WorkflowDefinition::from_file(&self.workspace.join(path))
                .map_err(|e| anyhow::anyhow!("解析 workflow 定义 {path} 失败: {e}"))?),
            None => Ok(default_definition()
                .map_err(|e| anyhow::anyhow!("内置默认流水线解析失败（开发期错误）: {e}"))?),
        }
    }

    /// 极速单节点流水线（`jojo run --fast`）。
    pub fn load_fast_workflow(&self) -> Result<WorkflowDefinition> {
        fast_definition().map_err(|e| anyhow::anyhow!("内置极速流水线解析失败（开发期错误）: {e}"))
    }

    /// 已记录名称的作业按原定义恢复，避免把游标套用到另一条流水线上。
    pub fn workflow_for(&self, meta: Option<&AssignmentMeta>) -> Result<WorkflowDefinition> {
        let name = meta.and_then(|m| m.workflow.as_deref());
        // 旧版 --fast 只存过单步报告和生成阶段。显式自定义定义优先。
        let legacy_fast = name.is_none()
            && self.config.workflow_path().is_none()
            && meta.is_some_and(|m| {
                m.paused
                    && m.cursor == 1
                    && m.phase == jojo_kernel::Phase::Generating
                    && m.artifact_seq.contains_key("report")
                    && !m.artifact_seq.contains_key("plan")
            });
        let definition = if name == Some("fast-assignment") || legacy_fast {
            self.load_fast_workflow()?
        } else {
            self.load_workflow()?
        };
        if let Some(expected) = name {
            anyhow::ensure!(definition.name == expected, "请加载原流水线 {expected}");
        }
        if let Some(m) = meta
            && !m.node_order.is_empty()
        {
            anyhow::ensure!(
                m.node_order
                    .iter()
                    .eq(definition.nodes.iter().map(|n| &n.id)),
                "流水线 {} 的节点顺序已变化，请使用作业原始定义恢复",
                definition.name
            );
        }
        Ok(definition)
    }

    /// 装配作业引擎；返回引擎与事件总线（前端订阅总线看节点/工具进度）。
    pub fn workflow_engine(
        &self,
        store: ArtifactStore,
        definition: WorkflowDefinition,
        approver: Box<dyn Approver>,
        options: EngineOptions,
    ) -> Result<(WorkflowEngine, EventBus)> {
        let provider = self.provider()?;
        let bus = EventBus::default();
        let gateway = self.approval_gateway(approver, &store, &bus)?;
        let config = EngineConfig::new(self.model())
            .max_steps(options.max_steps)
            .disclaimer(self.config.disclaimer());

        let engine = WorkflowEngine::builder(definition, store, provider, config)
            .registry(self.tools())
            .approval(gateway)
            .vault(self.vault())
            .ctx(Ctx::new(&self.workspace))
            .goal_mode(options.goal)
            .checkpoint_approver(options.checkpoint)
            .bus(bus.clone())
            .build();
        Ok((engine, bus))
    }

    /// 装配教学会话（真实 GUI 后端；标注开关来自 CLI/UI）。
    pub fn teach_session(
        &self,
        io: Arc<dyn TeachIO>,
        options: TeachOptions,
    ) -> Result<TeachSession> {
        let provider = self.provider()?;
        let mut config = ComputerUseConfig::new(self.model())
            .step_delay(std::time::Duration::from_millis(300))
            .annotate(options.annotate);
        if let Some(n) = options.max_demo_steps {
            config = config.max_steps(n);
        }
        Ok(TeachSession::with_real_backends(provider, config, io).with_vault(self.vault()))
    }

    /// 装配费曼教练会话。
    pub fn mastery_session(
        &self,
        io: Arc<dyn CoachIO>,
        max_followups: Option<usize>,
    ) -> Result<FeynmanSession> {
        let provider = self.provider()?;
        let followups = max_followups
            .or(self.config.mastery_max_followups())
            .unwrap_or(5);
        Ok(FeynmanSession::new(
            provider,
            MasteryConfig::new(self.model()).max_followups(followups),
            io,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> Host {
        Host::new(Config::default(), std::env::temp_dir()).with_vault(Arc::new(Vault::empty()))
    }

    #[test]
    fn offline_dashboard_forgets_configuration_and_rejects_gui_nodes_before_run() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = Host::offline(dir.path(), MockProvider::new("mock"));
        h.config.auto_approve = Some(true);
        h.config.workflow = Some("lesson.yml".into());
        h.config.provider = Some("openai".into());
        h.config.api_key = Some("dummy-only".into());
        std::fs::write(dir.path().join("lesson.yml"),
            "name: lesson\nnodes:\n  - { id: solve, role: solver, phase: generating, gui: true, outputs: [report] }\n").unwrap();
        let safe = h.for_offline_dashboard();
        assert!(!safe.config().auto_approve());
        assert_eq!(safe.provider_name(), "mock");
        assert!(safe.config().api_key.is_none());
        let result = safe.start_observed(crate::work::WorkCommand::Run {
            id: "hw".into(),
            title: String::new(),
            source: "test".into(),
            goal: true,
        });
        assert!(result.err().unwrap().to_string().contains("真实桌面"));
        assert!(safe.assignments().unwrap().is_empty());
    }

    #[test]
    fn exposes_config_and_defaults() {
        let h = host();
        assert_eq!(h.provider_name(), "mock");
        assert_eq!(h.model(), "gpt-4o-mini");
        assert!(!h.workspace().as_os_str().is_empty());
    }

    #[test]
    fn tools_include_gui_and_fs() {
        let h = host();
        let tools = h.tools();
        for name in ["read", "write", "shell", "web_search", "vault_list"] {
            assert!(tools.contains(name), "缺工具 {name}");
        }
    }

    #[test]
    fn loads_default_workflow() {
        let h = host();
        let def = h.load_workflow().unwrap();
        assert_eq!(def.nodes.len(), 4);
        assert_eq!(h.load_fast_workflow().unwrap().nodes.len(), 1);
    }

    #[test]
    fn system_prompt_mentions_workspace() {
        let h = host();
        let prompt = h.system_prompt_for_tools(&h.tools(), 12);
        assert!(prompt.contains("read"));
    }

    #[tokio::test]
    async fn chat_agent_runs_with_mock() {
        let h = host();
        let provider = h.provider().unwrap();
        let tools = h.tools();
        let system = h.system_prompt_for_tools(&tools, 12);
        let agent = h
            .chat_agent(
                provider,
                system,
                tools,
                Box::new(jojo_kernel::AutoApprove),
                EventBus::default(),
            )
            .unwrap();
        let out = agent.run("你好").await.unwrap();
        assert!(out.contains("你好"));
    }

    #[tokio::test]
    async fn workflow_engine_assembles() {
        let dir = tempfile::tempdir().unwrap();
        let store = ArtifactStore::init(dir.path(), "hw", "t", "s").unwrap();
        let h = Host::new(Config::default(), dir.path());
        let def = h.load_workflow().unwrap();
        let (engine, _bus) = h
            .workflow_engine(
                store,
                def,
                Box::new(jojo_kernel::AutoApprove),
                EngineOptions::new(Arc::new(jojo_workflow::AutoConfirm)).goal(true),
            )
            .unwrap();
        assert_eq!(engine.store().id(), "hw");
    }
}
