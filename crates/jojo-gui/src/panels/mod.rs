//! 面板只保存展示选择、编辑缓冲和临时回执。业务判断、工件查询与写入走 jojo-app。

pub mod chat;
pub mod document;
pub mod mastery;
pub mod navigation;
pub mod settings;
pub mod teach;
pub mod workflow;

use jojo_app::work::{WorkCommand, WorkEvent};
use jojo_app::{Decision, Phase};
use tokio::sync::mpsc::UnboundedReceiver;

#[allow(unused_imports)] // 供 Phase 2B 并行面板与外部测试复用
pub use mastery::{Mastery, Page};
#[allow(unused_imports)] // 供 Phase 2B 并行面板复用
pub use teach::{ImageView, Teaching};
#[allow(unused_imports)] // 供 Phase 2B 并行面板复用
pub use workflow::{Draft, Workflow};

use crate::theme::ThemeMode;

/// 主界面导航面板。
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Panel {
    #[default]
    Chat,
    Teach,
    Workflow,
    Mastery,
    Settings,
}

impl Panel {
    pub const ALL: [Self; 5] = [
        Self::Chat,
        Self::Teach,
        Self::Workflow,
        Self::Mastery,
        Self::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Chat => "会话",
            Self::Teach => "跟做教学",
            Self::Workflow => "作业流水线",
            Self::Mastery => "概念掌握",
            Self::Settings => "设置",
        }
    }
}

/// 当前正在运行的后台作业/教学/费曼任务句柄。
pub struct Task {
    pub id: String,
    pub owner: Panel,
    pub events: UnboundedReceiver<WorkEvent>,
}

/// 面板渲染回调产生的统一动作，由 `JojoApp::apply_action` 路由。
#[derive(Debug)]
#[allow(dead_code)] // 完整 Phase 2B 动作契约，供各并行面板直接返回
pub enum PanelAction {
    SwitchPanel(Panel),
    SelectAssignment(String),
    RefreshAssignments,
    Dispatch(WorkCommand),
    SubmitChat(String),
    ResetChat,
    CancelChat,
    ResolveApproval(Decision),
    SetTheme(ThemeMode),
    Reconfigure,
    ApplyHost {
        config: jojo_app::Config,
        workspace: std::path::PathBuf,
    },
    DismissNotice,
    Notice(Result<String, String>),
}

/// 将内核 `Phase` 映射为中文显示名。
#[allow(dead_code)] // 供 Phase 2B 侧栏与流水线面板使用
pub fn phase_name(phase: Phase) -> &'static str {
    match phase {
        Phase::Draft => "草稿",
        Phase::Analyzing => "分析",
        Phase::Planning => "规划",
        Phase::Gathering => "资料整理",
        Phase::Generating => "解答",
        Phase::Reviewing => "审核",
        Phase::Revising => "修订",
        Phase::AwaitingApproval => "待确认",
        Phase::Archived => "已归档",
    }
}
