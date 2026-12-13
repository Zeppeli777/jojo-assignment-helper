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
//! - [`artifact`]：`ArtifactStore`（`.jojo/assignments/<id>/` 纯文件工件协议，
//!   状态即文件、原子写、版本化工件名）
//! - [`phase`]：宏观 Phase 状态机（Draft→…→Archived，显式转移表）
//!
//! 规划中（后续里程碑）：
//! - `WorkflowEngine` 与默认作业流水线（jojo-workflow，M2）

pub mod approval;
pub mod artifact;
pub mod phase;
pub mod prompt;
pub mod react;
pub mod registry;
pub mod tool;
pub mod vault;

pub use approval::{
    ApprovalGateway, ApprovalRequest, Approver, AuditEntry, AuditLog, AutoApprove, AutoDeny,
    Decision, default_never_allow,
};
pub use artifact::{
    ASSIGNMENTS_DIR, ArtifactError, ArtifactRef, ArtifactStore, AssignmentMeta,
    parse_artifact_file_name,
};
pub use phase::{IllegalPhaseTransition, Phase, PhaseEvent};
pub use prompt::{
    DEFAULT_REACT_TEMPLATE, PromptError, PromptRenderer, REACT_TEMPLATE_NAME, ReactPromptData,
    ToolBrief, build_react_system_prompt, build_react_system_prompt_with_vault,
};
pub use react::{
    AgentEvent, EventBus, InvalidTransition, MicroState, ReActAgent, ReActConfig, ReactError,
    ReactEvent,
};
pub use registry::ToolRegistry;
pub use tool::{Ctx, Permission, Tool, ToolError, ToolOutput, ToolSchema, schema_for, schema_of};
pub use vault::{
    ArtifactHydration, EnvOrOsKeyringProvider, HydrateChannel, InspectionReport, MasterKey,
    MasterKeyProvider, MemoryKeyProvider, Sensitivity, VAULT_KEY_ENV, VAULT_PATH_ENV, Vault,
    VaultEntry, VaultEntryMeta, VaultError, VaultHealth, VaultPolicyError, default_vault_path,
    domain_matches, extract_domain, format_placeholder, mask_value, validate_key,
};
