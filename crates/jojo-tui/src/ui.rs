//! ratatui 渲染层：只读 [`App`] 状态，不做任何业务判断。

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use crate::app::{App, AppStatus, Role, ToolStatus};

pub fn render(f: &mut Frame, app: &App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(3),    // 会话流
            Constraint::Length(3), // 输入框
            Constraint::Length(1), // 状态栏
        ])
        .split(f.area());

    render_session(f, chunks[0], app);
    render_input(f, chunks[1], app);
    render_status(f, chunks[2], app);

    if app.pending_approval.is_some() {
        render_approval_dialog(f, app);
    }
}

fn render_session(f: &mut Frame, area: Rect, app: &App) {
    let mut lines: Vec<Line> = Vec::new();
    for line in &app.lines {
        match line.role {
            Role::User => {
                lines.push(Line::from(vec![
                    Span::styled(
                        "你 > ",
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(line.text.clone()),
                ]));
            }
            Role::Assistant => {
                let marker = if line.streaming { "▌" } else { "" };
                lines.push(Line::from(vec![
                    Span::styled(
                        "jojo> ",
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(line.text.clone()),
                    Span::styled(marker, Style::default().fg(Color::Green)),
                ]));
            }
            Role::System => {
                lines.push(Line::from(Span::styled(
                    line.text.clone(),
                    Style::default().fg(Color::Yellow),
                )));
            }
        }
        lines.push(Line::raw(""));
    }

    // 工具调用卡片
    for card in &app.tools {
        let (icon, color) = match card.status {
            ToolStatus::Running => ("⏳", Color::Yellow),
            ToolStatus::Ok => ("✓", Color::Green),
            ToolStatus::Error => ("✗", Color::Red),
            ToolStatus::Denied => ("⊘", Color::Red),
        };
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(format!("{icon} "), Style::default().fg(color)),
            Span::styled(
                card.name.clone(),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  {}", card.args_summary),
                Style::default().fg(Color::DarkGray),
            ),
            match card.duration_ms {
                Some(ms) => Span::styled(format!("  {ms}ms"), Style::default().fg(Color::DarkGray)),
                None => Span::raw(""),
            },
        ]));
        if !card.output.is_empty() {
            let preview: String = card.output.chars().take(200).collect();
            lines.push(Line::from(Span::styled(
                format!("    {preview}"),
                Style::default().fg(Color::Gray),
            )));
        }
        lines.push(Line::raw(""));
    }

    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            "输入消息开始对话；Esc 取消进行中的任务，Ctrl+C 退出。",
            Style::default().fg(Color::DarkGray),
        )));
    }

    let total = lines.len() as u16;
    let height = area.height.saturating_sub(2);
    let scroll = app.scroll.min(total.saturating_sub(height));

    let para = Paragraph::new(lines)
        .block(Block::default().borders(Borders::TOP).title(" 会话 "))
        .scroll((scroll, 0));
    f.render_widget(para, area);
}

fn render_input(f: &mut Frame, area: Rect, app: &App) {
    let cursor_pos = app.cursor as u16;
    let input = Paragraph::new(app.input.as_str())
        .block(Block::default().borders(Borders::ALL).title(" 输入 "));
    f.render_widget(input, area);
    // 光标（简单横定位；不处理横向滚动，超长输入可接受）
    f.set_cursor_position((
        area.x + 1 + cursor_pos.min(area.width.saturating_sub(2)),
        area.y + 1,
    ));
}

fn render_status(f: &mut Frame, area: Rect, app: &App) {
    let status = match app.status {
        AppStatus::Idle => "空闲",
        AppStatus::Thinking => "思考中…",
        AppStatus::RunningTools => "执行工具…",
    };
    let approval = if app.pending_approval.is_some() {
        " ｜ ⚠ 等待审批（y 批准 / n 拒绝 / e 编辑）"
    } else {
        ""
    };
    let notice = app
        .notice
        .as_deref()
        .map(|n| format!(" ｜ {n}"))
        .unwrap_or_default();
    let line = Line::from(vec![
        Span::styled(status, Style::default().fg(Color::Cyan)),
        Span::raw(format!(
            " ｜ tokens: prompt={} completion={} total={}",
            app.usage.prompt_tokens, app.usage.completion_tokens, app.usage.total_tokens
        )),
        Span::styled(approval, Style::default().fg(Color::Yellow)),
        Span::raw(notice),
    ]);
    f.render_widget(Paragraph::new(line), area);
}

fn render_approval_dialog(f: &mut Frame, app: &App) {
    let Some(pending) = &app.pending_approval else {
        return;
    };
    let area = centered_rect(70, 40, f.area());
    f.render_widget(Clear, area);

    let (title, body_lines) = if let Some(buffer) = &pending.edit_buffer {
        let mut lines = vec![
            Line::from(vec![
                Span::styled("工具: ", Style::default().fg(Color::DarkGray)),
                Span::raw(pending.request.tool.clone()),
                Span::raw("  目标: "),
                Span::raw(pending.request.target.clone()),
            ]),
            Line::raw(""),
            Line::from(Span::styled(
                "编辑参数 JSON（Enter 提交，Esc 返回 y/n）：",
                Style::default().fg(Color::Cyan),
            )),
        ];
        for l in buffer.lines() {
            lines.push(Line::raw(l.to_string()));
        }
        if let Some(err) = &pending.edit_error {
            lines.push(Line::from(Span::styled(
                err.clone(),
                Style::default().fg(Color::Red),
            )));
        }
        (" 审批 · 编辑参数 ", lines)
    } else {
        let lines = vec![
            Line::from(vec![
                Span::styled("工具: ", Style::default().fg(Color::DarkGray)),
                Span::raw(pending.request.tool.clone()),
            ]),
            Line::from(vec![
                Span::styled("权限: ", Style::default().fg(Color::DarkGray)),
                Span::raw(pending.request.permission.as_str()),
            ]),
            Line::from(vec![
                Span::styled("目标: ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    pending.request.target.clone(),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::raw(""),
            Line::from(Span::styled("参数:", Style::default().fg(Color::DarkGray))),
            Line::raw(pending.request.args.to_string()),
            Line::raw(""),
            Line::from(vec![
                Span::styled(
                    "y",
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(" 批准   "),
                Span::styled(
                    "n",
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                ),
                Span::raw(" 拒绝   "),
                Span::styled(
                    "e",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(" 编辑参数后批准"),
            ]),
        ];
        (" 审批请求 ", lines)
    };

    let para = Paragraph::new(body_lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Yellow))
                .title(title),
        )
        .wrap(Wrap { trim: false });
    f.render_widget(para, area);
}

/// 居中的百分比尺寸矩形。
fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let popup_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    let vertical = popup_layout[1];
    let horizontal = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical);
    horizontal[1]
}
