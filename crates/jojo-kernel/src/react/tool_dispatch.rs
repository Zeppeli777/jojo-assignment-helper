//! ReAct Acting 阶段：工具分发、审批闸门、瞬态展开与结果回流。

use std::time::Instant;

use jojo_llm::ToolCall;

use crate::approval::{ApprovalRequest, Decision};
use crate::tool::ToolOutput;

use super::loop_driver::ReActAgent;
use super::{AgentEvent, redaction_hook};

impl ReActAgent {
    /// Acting：按序执行工具调用（策略预检 → 审批 → 瞬态展开 → 执行 → 反向脱敏）。
    pub(super) async fn act(&self, calls: &[ToolCall]) -> Vec<(ToolCall, ToolOutput)> {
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

        let vault = self.vault.as_deref();

        // 1. Vault 策略预检（在审批与执行之前：缺 key / 越权通道直接拦截）
        let mut inspection = match redaction_hook::inspect_tool_args(vault, &call.name, &args) {
            Ok(rep) => rep,
            Err(err_out) => return err_out,
        };

        let permission = tool.permission();
        let has_secret = inspection.as_ref().is_some_and(|r| r.has_secret());
        let mut target = tool
            .approval_target(&args)
            .unwrap_or_else(|| call.arguments.clone());
        redaction_hook::annotate_approval_target(&mut target, inspection.as_ref());
        let needs_approval = permission.needs_approval() || has_secret;

        // 2. 事件广播与审批：全程仅传未展开的原始占位符，绝不把明文写进 UI 或 audit.log
        self.bus.publish(AgentEvent::ToolStart {
            call: call.clone(),
            permission,
            needs_approval,
        });

        if needs_approval && let Some(gateway) = &self.approval {
            let decision = gateway
                .check_target(
                    ApprovalRequest {
                        tool: call.name.clone(),
                        target: target.clone(),
                        permission,
                        args: args.clone(),
                    },
                    has_secret,
                    |edited| tool.approval_target(edited),
                )
                .await;
            match decision {
                Decision::Deny => return ToolOutput::denied(&target),
                Decision::Approve | Decision::ApproveSession => {}
                // 用户编辑了参数：按编辑后的参数重跑 Vault 策略预检
                Decision::Edit(edited) => {
                    args = edited;
                    inspection = match redaction_hook::inspect_tool_args(vault, &call.name, &args) {
                        Ok(rep) => rep,
                        Err(err_out) => return err_out,
                    };
                }
            }
        }

        // 3. 执行前瞬态展开（Hydrate）
        let exec_args =
            match redaction_hook::hydrate_tool_args(vault, &call.name, args, inspection.as_ref()) {
                Ok(v) => v,
                Err(err_out) => return err_out,
            };

        // 4. 执行工具并对全部输出/报错强制反向脱敏（Redact）
        let raw_output = match tool.run(&self.ctx, exec_args).await {
            Ok(output) => output,
            Err(e) => ToolOutput::error(e.to_string()),
        };
        redaction_hook::redact_tool_output(vault, raw_output)
    }
}
