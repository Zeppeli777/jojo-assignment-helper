//! 后台桥：tokio runtime + 命令/事件通道（GUI 线程 ↔ 内核）。
//!
//! egui 是同步事件循环，内核是 tokio；这里用一个后台 runtime 线程做转换：
//! - UI → 内核：`mpsc<UiCommand>`（提交对话 / 取消）
//! - 内核 → UI：`mpsc<UiEvent>`（AgentEvent / 审批请求 / 提示）
//!
//! 事件到达后调 `ctx.request_repaint()`，让 egui 立刻重绘（流式输出才不卡）。

use std::sync::Arc;

use jojo_app::{AgentEvent, ApprovalPrompt, ChannelApprover, Host};
use jojo_kernel::react::EventBus;
use tokio::sync::mpsc;

/// UI 发给内核的命令。
#[derive(Debug)]
pub enum UiCommand {
    /// 提交一轮对话。
    Submit(String),
    /// 取消进行中的任务。
    Cancel,
    /// 重置多轮对话历史。
    Reset,
    /// 重建 agent（重读 `jojo.toml` / 环境变量后重建）。
    Reconfigure,
}

/// 内核发给 UI 的事件。
pub enum UiEvent {
    /// Agent 事件（流式 token / 工具卡片 / 审批广播 / 完成）。
    Agent(AgentEvent),
    /// 需要用户审批（带回执通道，UI 决定后 `reply.send`）。
    Approval(ApprovalPrompt),
    /// 一次对话结束（回到空闲）。
    TurnFinished { error: Option<String> },
    /// 配置重载完成。
    Reconfigured { provider: String, model: String },
    /// 提示信息。
    Notice(String),
}

/// 前端桥：持有命令发送端与事件接收端。
pub struct Bridge {
    cmd_tx: mpsc::UnboundedSender<UiCommand>,
    pub events: mpsc::UnboundedReceiver<UiEvent>,
    /// 后台线程句柄（drop 时随进程退出）。
    _thread: std::thread::JoinHandle<()>,
}

impl Bridge {
    /// 启动后台 runtime，返回前端桥。
    pub fn start(host: Host, egui_ctx: egui::Context) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (ui_tx, ui_rx) = mpsc::unbounded_channel();

        let thread = std::thread::Builder::new()
            .name("jojo-agent".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("构建 tokio runtime 失败");
                runtime.block_on(agent_loop(host, cmd_rx, ui_tx, egui_ctx));
            })
            .expect("启动后台线程失败");

        Self {
            cmd_tx,
            events: ui_rx,
            _thread: thread,
        }
    }

    pub fn send(&self, cmd: UiCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn submit(&self, text: impl Into<String>) {
        self.send(UiCommand::Submit(text.into()));
    }

    pub fn cancel(&self) {
        self.send(UiCommand::Cancel);
    }

    pub fn reset(&self) {
        self.send(UiCommand::Reset);
    }
}

/// 后台主循环：装配 agent → 跑对话 → 转发事件。
async fn agent_loop(
    mut host: Host,
    mut cmd_rx: mpsc::UnboundedReceiver<UiCommand>,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
    egui_ctx: egui::Context,
) {
    let (approver, mut approval_rx) = ChannelApprover::channel();
    let bus = EventBus::new(256);
    let mut events = bus.subscribe();

    let mut agent = match build_agent(&host, approver, &bus) {
        Ok(a) => Arc::new(a),
        Err(e) => {
            let _ = ui_tx.send(UiEvent::Notice(format!("初始化失败：{e}")));
            return;
        }
    };
    let mut turn: Option<tokio::task::JoinHandle<()>> = None;

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(UiCommand::Submit(text)) => {
                        if let Some(task) = turn.take() { task.abort(); }
                        let agent = Arc::clone(&agent);
                        let tx = ui_tx.clone();
                        turn = Some(tokio::spawn(async move {
                            let result = agent.run(&text).await;
                            let error = result.err().map(|e| e.to_string());
                            let _ = tx.send(UiEvent::TurnFinished { error });
                        }));
                    }
                    Some(UiCommand::Cancel) => {
                        if let Some(task) = turn.take() { task.abort(); }
                        let _ = ui_tx.send(UiEvent::TurnFinished { error: None });
                    }
                    Some(UiCommand::Reset) => {
                        if let Some(task) = turn.take() { task.abort(); }
                        agent.reset().await;
                        let _ = ui_tx.send(UiEvent::TurnFinished { error: None });
                        let _ = ui_tx.send(UiEvent::Notice("会话历史已重置".into()));
                    }
                    Some(UiCommand::Reconfigure) => {
                        if let Some(task) = turn.take() { task.abort(); }
                        let fresh_cfg = jojo_app::Config::load();
                        host = Host::new(fresh_cfg, host.workspace().to_path_buf());
                        let (approver, new_rx) = ChannelApprover::channel();
                        approval_rx = new_rx;
                        match build_agent(&host, approver, &bus) {
                            Ok(a) => {
                                agent = Arc::new(a);
                                let _ = ui_tx.send(UiEvent::Reconfigured {
                                    provider: host.provider_name().to_string(),
                                    model: host.model(),
                                });
                                let _ = ui_tx.send(UiEvent::Notice("已重读配置并重建会话".into()));
                            }
                            Err(e) => { let _ = ui_tx.send(UiEvent::Notice(format!("重建失败：{e}"))); }
                        }
                    }
                    None => break,
                }
            }
            event = events.recv() => {
                if let Ok(ev) = event {
                    let _ = ui_tx.send(UiEvent::Agent(ev));
                }
            }
            prompt = approval_rx.recv() => {
                if let Some(p) = prompt {
                    let _ = ui_tx.send(UiEvent::Approval(p));
                }
            }
        }
        egui_ctx.request_repaint();
    }
}

/// 按当前配置装配 chat agent。
fn build_agent(
    host: &Host,
    approver: ChannelApprover,
    bus: &EventBus,
) -> anyhow::Result<jojo_kernel::react::ReActAgent> {
    let provider = host.provider()?;
    let tools = host.tools();
    let system = host
        .config()
        .system
        .clone()
        .unwrap_or_else(|| host.system_prompt_for_tools(&tools, 12));
    host.chat_agent(provider, system, tools, Box::new(approver), bus.clone())
}
