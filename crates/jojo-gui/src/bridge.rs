//! 后台桥：tokio runtime + 命令/事件通道（GUI 线程 ↔ 内核）。
//!
//! UI → 内核：`mpsc<UiCommand>`（提交对话 / 取消 / 重置 / 重载配置）
//! 内核 → UI：`mpsc<UiEvent>`（AgentEvent / 审批请求 / 提示），可移交给 GPUI `cx.spawn` 消费。

use std::sync::Arc;

use jojo_app::work::{WorkClient, work_channel};
use jojo_app::{ChannelApprover, Host};
use jojo_kernel::react::EventBus;
use tokio::sync::{mpsc, watch};

/// 与 TUI 共用的统一前后端协议（定义在 `jojo-app::session`）。
pub use jojo_app::{SessionCommand as UiCommand, SessionEvent as UiEvent};

/// 前端桥：持有命令发送端、事件接收端与 WorkClient。
pub struct Bridge {
    cmd_tx: mpsc::UnboundedSender<UiCommand>,
    pub events: mpsc::UnboundedReceiver<UiEvent>,
    events_rx: Option<mpsc::UnboundedReceiver<UiEvent>>,
    pub work: WorkClient,
    pub active_host: watch::Receiver<Host>,
    /// 后台线程句柄（drop 时随进程退出）。
    _thread: std::thread::JoinHandle<()>,
}

impl Bridge {
    /// 启动后台 runtime，返回前端桥。
    pub fn start(host: Host) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (ui_tx, ui_rx) = mpsc::unbounded_channel();
        let (_dummy_tx, dummy_rx) = mpsc::unbounded_channel();
        let (work, runner) = work_channel();
        let (host_tx, active_host) = watch::channel(host);

        let thread = std::thread::Builder::new()
            .name("jojo-agent".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("构建 tokio runtime 失败");
                runtime.block_on(async move {
                    tokio::join!(agent_loop(host_tx, cmd_rx, ui_tx), runner.run(|| {}),);
                });
            })
            .expect("启动后台线程失败");

        Self {
            cmd_tx,
            events: ui_rx,
            events_rx: Some(dummy_rx),
            work,
            active_host,
            _thread: thread,
        }
    }

    /// 取出事件接收端移交给 GPUI `cx.spawn`（仅第一次返回 `Some`）。
    /// 测试代码可直接通过 `bridge.events.recv().await` 读取。
    pub fn take_events(&mut self) -> Option<mpsc::UnboundedReceiver<UiEvent>> {
        let placeholder = self.events_rx.take()?;
        let rx = std::mem::replace(&mut self.events, placeholder);
        Some(rx)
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
    host_tx: watch::Sender<Host>,
    mut cmd_rx: mpsc::UnboundedReceiver<UiCommand>,
    ui_tx: mpsc::UnboundedSender<UiEvent>,
) {
    let (approver, mut approval_rx) = ChannelApprover::channel();
    let bus = EventBus::new(256);
    let mut events = bus.subscribe();

    let mut agent = build_agent(&host_tx.borrow(), approver, &bus)
        .map(Arc::new)
        .map_err(|e| format!("初始化失败：{e}"));
    if let Err(message) = &agent {
        let _ = ui_tx.send(UiEvent::Notice(message.clone()));
    }
    let mut turn: Option<tokio::task::JoinHandle<Option<String>>> = None;

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(UiCommand::Submit(text)) => {
                        if let Some(task) = turn.take() { task.abort(); let _ = task.await; }
                        match &agent {
                            Ok(current) => {
                                let current = Arc::clone(current);
                                turn = Some(tokio::spawn(async move {
                                    let result = current.run(&text).await;
                                    result.err().map(|e| e.to_string())
                                }));
                            }
                            Err(message) => {
                                let _ = ui_tx.send(UiEvent::TurnFinished { error: Some(message.clone()) });
                            }
                        }
                    }
                    Some(UiCommand::Cancel) => {
                        if let Some(task) = turn.take() { task.abort(); let _ = task.await; }
                        events = bus.subscribe();
                        let _ = ui_tx.send(UiEvent::TurnFinished { error: None });
                    }
                    Some(UiCommand::Reset) => {
                        if let Some(task) = turn.take() { task.abort(); let _ = task.await; }
                        events = bus.subscribe();
                        if let Ok(current) = &agent { current.reset().await; }
                        let _ = ui_tx.send(UiEvent::TurnFinished { error: None });
                        let _ = ui_tx.send(UiEvent::Notice("会话历史已重置".into()));
                    }
                    Some(UiCommand::Reconfigure) => {
                        if let Some(task) = turn.take() { task.abort(); let _ = task.await; }
                        events = bus.subscribe();
                        let host = host_tx.borrow().reloaded();
                        let (approver, new_rx) = ChannelApprover::channel();
                        match build_agent(&host, approver, &bus) {
                            Ok(a) => {
                                approval_rx = new_rx;
                                agent = Ok(Arc::new(a));
                                host_tx.send_replace(host.clone());
                                let _ = ui_tx.send(UiEvent::Reconfigured {
                                    provider: host.provider_name().to_string(),
                                    model: host.model(),
                                });
                                let _ = ui_tx.send(UiEvent::Notice("已重读配置并重建会话".into()));
                            }
                            Err(e) => { let _ = ui_tx.send(UiEvent::Notice(format!("重建失败：{e}"))); }
                        }
                    }
                    Some(UiCommand::Apply { config, workspace }) => {
                        if let Some(task) = turn.take() { task.abort(); let _ = task.await; }
                        events = bus.subscribe();
                        let host = host_tx.borrow().reconfigured(*config, workspace);
                        let (approver, new_rx) = ChannelApprover::channel();
                        match build_agent(&host, approver, &bus) {
                            Ok(a) => {
                                approval_rx = new_rx;
                                agent = Ok(Arc::new(a));
                                host_tx.send_replace(host.clone());
                                let _ = ui_tx.send(UiEvent::Reconfigured {
                                    provider: host.provider_name().to_string(),
                                    model: host.model(),
                                });
                                let _ = ui_tx.send(UiEvent::Notice(
                                    "已应用模型与工作区配置并重建会话".into(),
                                ));
                            }
                            Err(e) => {
                                let _ = ui_tx.send(UiEvent::Notice(format!("应用配置失败：{e}")));
                            }
                        }
                    }
                    None => break,
                }
            }
            // 同一转发者保证先送达所有 token，再关闭当前助手消息。
            result = async { turn.as_mut().unwrap().await }, if turn.is_some() => {
                turn = None;
                loop {
                    match events.try_recv() {
                        Ok(ev) => { let _ = ui_tx.send(UiEvent::Agent(ev)); }
                        Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
                let error = result.unwrap_or_else(|e| Some(e.to_string()));
                let _ = ui_tx.send(UiEvent::TurnFinished { error });
            }
            event = events.recv() => {
                if let Ok(ev) = event {
                    let _ = ui_tx.send(UiEvent::Agent(ev));
                }
            }
            Some(prompt) = approval_rx.recv() => {
                let _ = ui_tx.send(UiEvent::Approval(prompt));
            }
        }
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
