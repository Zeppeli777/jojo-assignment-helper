//! jojo-workflow：作业流水线（嫁接 final-project 的多角色编排主题）。
//!
//! - [`definition`]：YAML workflow 定义（节点 = 角色 agent：role / tools /
//!   inputs / outputs / checkpoint / loop_to / max_revisions）
//! - [`engine`]：WorkflowEngine（节点卡点审批 Q9 + goal 模式 + 断点恢复）
//! - [`prompts`]：角色提示词模板（handlebars）
//! - [`defaults`]：内置默认流水线 analyze→plan→gather→generate→review→revise→archive

mod default_pipeline;
mod definition;
mod engine;
mod prompts;

pub use default_pipeline::{
    DEFAULT_PIPELINE_YAML, FAST_PIPELINE_YAML, default_definition, fast_definition,
};
pub use definition::{DefinitionError, NodeDef, Role, WorkflowDefinition};
pub use engine::{
    AutoConfirm, AutoDecline, CheckpointApprover, EngineConfig, EngineError, RunOutcome,
    WorkflowEngine,
};
