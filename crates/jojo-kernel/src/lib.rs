//! jojo-kernel：核心库（kernel-first 的"内核"）。
//!
//! 规划内容（随里程碑落地，见 PLAN.md）：
//! - 两态状态机：宏观 Workflow 状态机（Draft→…→Archived）+ 微观 ReAct 循环
//!   （Thinking→Acting→Observing→Done），全部 enum + match，编译器强制穷尽转移
//! - `ToolRegistry`：`Tool` trait 注册表与权限分级（ReadOnly | Write | Exec）
//! - `WorkflowEngine`：YAML 定义的作业流水线调度
//! - `ApprovalGateway`：Write/Exec 审批队列 + glob 白名单 + audit log
//! - `ArtifactStore`：`.jojo/assignments/<id>/` 纯文件工件协议（状态即文件，重启无损）
//! - `EventBus`：tokio mpsc 事件总线，任意状态可暂停/恢复/人工接管
