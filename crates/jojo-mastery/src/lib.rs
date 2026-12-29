//! jojo-mastery：「掌握作业」模块（PLAN.md M3，差异化能力）。
//!
//! 工作流：**概念抽取** → **费曼教练对话**（你讲，它只挑错和追问，直到真讲通）
//! → **概念卡**（保留并讲透专业名词本身，不用通俗说法替换）→ **掌握度报告**
//! （讲清了什么 / 卡在哪 / 下次复习什么）。产出全部进同一个 ArtifactStore。
//!
//! - [`concepts`]：从作业工件抽概念清单（专业名词原样保留）
//! - [`coach`]：费曼会话（S5 结构化判定 / S4 追问上限默认 5、0=不限 / 全程落盘）
//! - [`cards`]：每个概念一张 md 卡片（定义/为什么重要/易错点/自测题）
//! - [`report`]：掌握度报告
//! - [`prompts`]：handlebars 模板（strict 模式）

mod cards;
mod coach;
mod concepts;
mod prompts;
mod report;

pub use cards::{CARD_PREFIX, CardError, generate_cards};
pub use coach::{
    CoachIO, ConceptOutcome, ConceptResult, FeynmanSession, Judgment, MasteryConfig, MasteryError,
    MasteryProgress, PROGRESS_ARTIFACT, TRANSCRIPT_ARTIFACT, Turn, TurnRole, parse_judgment,
};
pub use concepts::{Concept, ExtractError, extract_concepts, parse_concepts};
pub use prompts::MasteryRenderer;
pub use report::{REPORT_ARTIFACT, ReportError, generate_report};
