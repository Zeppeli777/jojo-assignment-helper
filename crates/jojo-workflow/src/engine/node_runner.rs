//! 单节点执行：阶段推进、工具子集装配、提示词与输入材料拼装、Vault 工件展开/脱敏。

use std::sync::Arc;
use std::time::Instant;

use jojo_kernel::ToolRegistry;
use jojo_kernel::react::{ReActAgent, ReActConfig};
use jojo_tools::truncate_with_marker;

use crate::definition::{NodeDef, Role};
use crate::prompts::{NodePromptData, REVIEWER_VERDICT_RULES, disclaimer_rule, role_instruction};

use super::{EngineError, NodeOutcome, WorkflowEngine, verdict};

impl WorkflowEngine {
    /// 执行单个节点：阶段推进 → 工具子集 → 提示词 → agent → 判定。
    pub(super) async fn run_node(
        &mut self,
        node: &NodeDef,
        started: &mut impl FnMut(&NodeDef, &jojo_kernel::ArtifactStore),
    ) -> Result<NodeOutcome, EngineError> {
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
        started(node, &self.store);
        tracing::info!(
            node = %node.id,
            role = %node.role.as_str(),
            phase = %node.phase.as_str(),
            "开始节点"
        );

        // 2. 装配节点工具子集（先于 system prompt 渲染，确保包含 gui 工具）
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

        // 3. system prompt（自定义模板按节点 id 独立注册，绝不泄漏到后续节点；不含 inputs_block）
        let system = self.build_system_prompt(node, &tools)?;

        // 4. 输入材料 + 任务消息（inputs 只放在 user_msg，避免 system+user 双份重复）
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

        // 5. 运行节点 ReActAgent
        let started = Instant::now();
        let text = agent.run(&user_msg).await?;
        tracing::info!(
            node = %node.id,
            elapsed_ms = started.elapsed().as_millis() as u64,
            chars = text.chars().count(),
            "agent 回复完成"
        );

        // 6. reviewer 判定
        if node.role == Role::Reviewer
            && let Some(reason) = verdict::extract_verdict(&self.verdict_re, &text)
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
    pub(super) fn prepare_artifact_text(&self, node_id: &str, text: &str) -> String {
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
}
