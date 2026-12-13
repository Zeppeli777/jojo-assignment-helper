//! TUI 主循环：终端装配 + 事件编排 + 帧节流渲染（PLAN.md M1-5）。
//!
//! 结构：
//! - `build_agent` 闭包由调用方提供：把 [`TuiApprover`] 接进审批网关、
//!   把 [`EventBus`] 接进网关广播，返回装配好的 [`ReActAgent`]；
//! - 本模块只管：raw mode/alternate screen 装配、五路 select（按键 / agent
//!   事件 / 审批请求 / 用户提交 / 渲染 tick）、按 33ms 节流重绘。

use std::io::{self, Stdout};
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{Event as CEvent, EventStream};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use futures::StreamExt;
use jojo_kernel::react::{AgentEvent, EventBus, ReActAgent};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc;

use crate::app::{App, AppStatus, OutboundMsg, PendingApproval};
use crate::approver::{ApprovalPrompt, TuiApprover};
use crate::ui;

/// 渲染节流间隔（~30fps）。
const FRAME_INTERVAL: Duration = Duration::from_millis(33);

type Term = Terminal<CrosstermBackend<Stdout>>;

/// 终端装配/拆卸守卫：panic 或提前返回也能恢复终端状态。
struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
    }
}

/// 启动 TUI。`build_agent` 在终端就绪后调用，拿到 TuiApprover 与 EventBus。
pub async fn run_tui<F>(build_agent: F) -> anyhow::Result<()>
where
    F: FnOnce(TuiApprover, EventBus) -> ReActAgent + Send,
{
    // 先建通道再装配终端：装配失败不影响通道所有权
    let (approval_tx, mut approval_rx) = mpsc::unbounded_channel::<ApprovalPrompt>();
    let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel::<OutboundMsg>();

    let bus = EventBus::default();
    let agent = Arc::new(build_agent(TuiApprover::new(approval_tx), bus.clone()));
    let mut events_rx = bus.subscribe();

    // 装配终端
    enable_raw_mode()?;
    let _guard = TerminalGuard;
    execute!(io::stdout(), EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    terminal.clear()?;

    let mut app = App::new();
    let mut key_events = EventStream::new();
    let mut agent_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut ticker = tokio::time::interval(FRAME_INTERVAL);

    let result = run_loop(
        &mut terminal,
        &mut app,
        &mut key_events,
        &mut events_rx,
        &mut approval_rx,
        &mut outbound_rx,
        &outbound_tx,
        &mut agent_task,
        &mut ticker,
        &bus,
        &agent,
    )
    .await;

    // 收尾：中止还在跑的 agent 任务，恢复终端（_guard 兜底）
    if let Some(task) = agent_task.take() {
        task.abort();
    }
    terminal.show_cursor().ok();
    result
}

#[allow(clippy::too_many_arguments)]
async fn run_loop(
    terminal: &mut Term,
    app: &mut App,
    key_events: &mut EventStream,
    events_rx: &mut tokio::sync::broadcast::Receiver<AgentEvent>,
    approval_rx: &mut mpsc::UnboundedReceiver<ApprovalPrompt>,
    outbound_rx: &mut mpsc::UnboundedReceiver<OutboundMsg>,
    outbound: &mpsc::UnboundedSender<OutboundMsg>,
    agent_task: &mut Option<tokio::task::JoinHandle<()>>,
    ticker: &mut tokio::time::Interval,
    bus: &EventBus,
    agent: &Arc<ReActAgent>,
) -> anyhow::Result<()> {
    loop {
        tokio::select! {
            // 终端按键 / 粘贴
            maybe_event = key_events.next() => {
                match maybe_event {
                    Some(Ok(CEvent::Key(key))) => app.handle_key(key, outbound),
                    Some(Ok(CEvent::Paste(text))) => app.paste(&text),
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        app.push_system_line(format!("终端事件错误：{e}"));
                    }
                    None => break,
                }
            }
            // agent 事件广播
            event = events_rx.recv() => {
                match event {
                    Ok(ev) => app.apply(&ev),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        tracing::debug!("TUI 事件接收滞后，跳过 {n} 条");
                    }
                    Err(_) => {}
                }
            }
            // 审批请求（TuiApprover → UI）
            approval = approval_rx.recv() => {
                if let Some(prompt) = approval {
                    app.push_approval(PendingApproval {
                        request: prompt.request,
                        tx: prompt.reply,
                        edit_buffer: None,
                        edit_error: None,
                    });
                }
            }
            // 用户提交 / 取消
            msg = outbound_rx.recv() => {
                match msg {
                    Some(OutboundMsg::Submit(text)) => {
                        spawn_agent_task(agent_task, bus, Arc::clone(agent), text);
                        app.status = AppStatus::Thinking;
                        app.dirty = true;
                    }
                    Some(OutboundMsg::Cancel) => {
                        if let Some(task) = agent_task.take() {
                            task.abort();
                        }
                        // 解除可能挂起的审批（oneshot 随 abort 失效，显式拒绝更干净）
                        app.cancel_pending_approval();
                        bus.publish(AgentEvent::Failed { error: "已取消".into() });
                        app.status = AppStatus::Idle;
                        app.dirty = true;
                    }
                    Some(OutboundMsg::Reset) => {
                        if let Some(task) = agent_task.take() {
                            task.abort();
                        }
                        app.cancel_pending_approval();
                        agent.reset().await;
                        app.status = AppStatus::Idle;
                        app.dirty = true;
                    }
                    None => break,
                }
            }
            // 渲染 tick（节流：脏了才画）
            _ = ticker.tick() => {
                if app.dirty {
                    terminal.draw(|f| ui::render(f, app))?;
                    app.dirty = false;
                }
            }
        }

        if app.should_quit {
            break;
        }
    }
    Ok(())
}

/// 起一轮 agent 任务；结果经总线事件（Finished/Failed）回流 UI。
fn spawn_agent_task(
    slot: &mut Option<tokio::task::JoinHandle<()>>,
    bus: &EventBus,
    agent: Arc<ReActAgent>,
    text: String,
) {
    if let Some(task) = slot.take() {
        task.abort();
    }
    let bus = bus.clone();
    *slot = Some(tokio::spawn(async move {
        if let Err(e) = agent.run(&text).await {
            tracing::error!(error = %e, "agent 任务失败");
            bus.publish(AgentEvent::Failed {
                error: e.to_string(),
            });
        }
    }));
}
