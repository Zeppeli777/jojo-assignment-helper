//! jojo-workflow：作业流水线（嫁接 final-project 的多角色编排主题）。
//!
//! 规划内容：
//! - 节点 = 角色 agent（system prompt .hbs 模板 + 工具子集 + 验收器）
//! - 验收器 = schema 校验 + 内容检查，不合格自动重试并降温
//! - 默认流水线：analyze → plan → gather → generate → review(loop≤2) → archive(human)
//! - YAML 自定义 workflow 定义
