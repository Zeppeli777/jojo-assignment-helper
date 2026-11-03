//! jojo-kernel：核心库（kernel-first 的"内核"）。
//!
//! 已落地：
//! - [`tool`]：`Tool` trait + schemars schema + 权限分级（ReadOnly/Write/Exec/Gui）
//! - [`registry`]：`ToolRegistry` 按名字/权限天花板过滤工具子集
//! - [`react`]：微观 ReAct 状态机（Thinking→Acting→Observing→Done，显式转移表）
//!   + [`ReActAgent`] runner + broadcast [`EventBus`]
//! - [`approval`]：审批网关（glob 白名单 + 永不放行清单 + Approver + JSONL audit log）
//! - [`prompt`]：handlebars system prompt 模板（随工具集变化）
//!
//! 规划中（后续里程碑）：
//! - 宏观 Workflow 状态机（Draft→…→Archived）与 `WorkflowEngine`（M2）
//! - `ArtifactStore`：`.jojo/assignments/<id>/` 纯文件工件协议（M2）

pub mod approval;
pub mod prompt;
pub mod react;
pub mod registry;
pub mod tool;

pub use approval::{
    ApprovalGateway, ApprovalRequest, Approver, AuditEntry, AuditLog, AutoApprove, AutoDeny,
    Decision, default_never_allow,
};
pub use prompt::{
    DEFAULT_REACT_TEMPLATE, PromptError, PromptRenderer, REACT_TEMPLATE_NAME, ReactPromptData,
    ToolBrief, build_react_system_prompt,
};
pub use react::{
    AgentEvent, EventBus, InvalidTransition, MicroState, ReActAgent, ReActConfig, ReactError,
    ReactEvent,
};
pub use registry::ToolRegistry;
pub use tool::{Ctx, Permission, Tool, ToolError, ToolOutput, ToolSchema, schema_for, schema_of};
