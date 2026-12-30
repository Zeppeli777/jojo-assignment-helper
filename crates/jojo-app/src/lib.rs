//! jojo-app：前端共享层（kernel-first 的「应用层」）。
//!
//! 目的：CLI / TUI / GUI 三个前端只写「收输入 + 画界面」，其余装配全部共用：
//! - [`Config`]：`jojo.toml` + `JOJO_*` 环境变量（各前端同一套）
//! - [`build_provider`]：mock / OpenAI 兼容 / Anthropic 选型
//! - [`ChannelApprover`]：审批请求 → 前端弹窗 → oneshot 回执（TUI/GUI 通用）
//! - [`Host`]：chat agent / workflow 引擎 / 教学会话 / 费曼会话的统一装配
//! - [`work`]：作业、教学、掌握度命令和回执，以及从工件重建的只读快照
//!
//! 边界：本层不做任何展示（不 print、不画 UI），也不做跨进程通信；
//! M5 的 REST/WS 只需要把这层的 trait 与事件包成协议。

mod approval;
mod config;
mod host;
mod provider;
pub mod session;
pub mod work;

pub use approval::{ApprovalPrompt, ChannelApprover};
pub use config::{
    Config, FileConfig, active_env_overrides, default_config_path, file_has_api_key,
    global_config_path, is_global_config_path, save_config_path,
};
pub use host::{EngineOptions, Host, TeachOptions};
pub use provider::build_provider;
pub use session::{
    ApprovalDialog, ChatLine, LineRole, SessionCommand, SessionEvent, SessionState, SessionStatus,
    ToolCard, ToolStatus, format_approval_notice, format_decision_label, preview_output,
    summarize_args,
};

// 前端常用的内核/工具类型再导出，避免每个前端重复写依赖路径。
pub use jojo_kernel::Phase;
pub use jojo_kernel::approval::{ApprovalRequest, Approver, Decision};
pub use jojo_kernel::artifact::{ArtifactRef, ArtifactStore, AssignmentMeta};
pub use jojo_kernel::react::{AgentEvent, EventBus, ReActAgent, ReActConfig, ReactError};
pub use jojo_kernel::{
    Permission, Sensitivity, ToolRegistry, Vault, VaultEntry, VaultEntryMeta, VaultHealth,
    default_vault_path, extract_domain, format_placeholder, mask_value, validate_key,
};
pub use jojo_llm::Provider;
pub use jojo_mastery::{Concept, ConceptOutcome, ConceptResult, Turn, TurnRole};
pub use jojo_tools::teach::{TeachIO, TeachProgress, TeachStep};
pub use jojo_tools::{ShellBackend, annotate_png, demo_annotations};
