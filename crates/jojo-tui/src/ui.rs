//! ratatui 渲染层（Johnny-Style 午夜靛蓝风格）：只读 [`App`] 状态，不做任何业务判断。

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};

use crate::app::{App, AppStatus, Role, ToolStatus};
use crate::theme::{
    BADGE_INDIGO, BORDER_DEFAULT, BORDER_STRONG, DEEP_NAVY, HORSESHOE_GOLD, INK_PRIMARY,
    INK_SECONDARY, JOCKEY_INDIGO, STAR_PINK, STATUS_ERROR, STATUS_SUCCESS, TRACK_BLUE,
    TRACK_BLUE_STRONG,
};

pub fn render(f: &mut Frame, app: &App) {
    // 全局午夜靛蓝底色
    f.render_widget(
        Block::default().style(Style::default().bg(DEEP_NAVY).fg(INK_PRIMARY)),
        f.area(),
    );

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Johnny-Style 顶栏
            Constraint::Min(3),    // 会话流
            Constraint::Length(3), // 输入框
            Constraint::Length(1), // 状态栏
        ])
        .split(f.area());

    render_header(f, chunks[0]);
    render_session(f, chunks[1], app);
    render_input(f, chunks[2], app);
    render_status(f, chunks[3], app);

    if app.pending_approval.is_some() {
        render_approval_dialog(f, app);
    }
}

fn render_header(f: &mut Frame, area: Rect) {
    let line = Line::from(vec![
        Span::styled(
            " ★ JOJO ",
            Style::default()
                .bg(BADGE_INDIGO)
                .fg(HORSESHOE_GOLD)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  ", Style::default().bg(JOCKEY_INDIGO)),
        Span::styled(
            "STEEL BALL RUN AGENT",
            Style::default()
                .bg(JOCKEY_INDIGO)
                .fg(TRACK_BLUE)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "  ·  Enter 发送  /reset 重置  Esc 取消  Ctrl+C 退出",
            Style::default().bg(JOCKEY_INDIGO).fg(INK_SECONDARY),
        ),
    ]);
    f.render_widget(
        Paragraph::new(line).style(Style::default().bg(JOCKEY_INDIGO)),
        area,
    );
}

fn render_session(f: &mut Frame, area: Rect, app: &App) {
    let mut lines: Vec<Line> = Vec::new();
    for line in &app.lines {
        match line.role {
            Role::User => {
                lines.push(Line::from(vec![
                    Span::styled(
                        " 你 ",
                        Style::default()
                            .bg(TRACK_BLUE_STRONG)
                            .fg(DEEP_NAVY)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" "),
                    Span::styled(line.text.clone(), Style::default().fg(INK_PRIMARY)),
                ]));
            }
            Role::Assistant => {
                let marker = if line.streaming { "▌" } else { "" };
                lines.push(Line::from(vec![
                    Span::styled(
                        " ★ jojo ",
                        Style::default()
                            .bg(BADGE_INDIGO)
                            .fg(STAR_PINK)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" "),
                    Span::styled(line.text.clone(), Style::default().fg(INK_PRIMARY)),
                    Span::styled(marker, Style::default().fg(HORSESHOE_GOLD)),
                ]));
            }
            Role::System => {
                lines.push(Line::from(vec![
                    Span::styled("┃ ", Style::default().fg(HORSESHOE_GOLD)),
                    Span::styled(line.text.clone(), Style::default().fg(HORSESHOE_GOLD)),
                ]));
            }
        }
        lines.push(Line::raw(""));
    }

    // 工具调用卡片（带左侧强调竖条）
    for card in &app.tools {
        let (icon, color) = match card.status {
            ToolStatus::Running => ("⏳", HORSESHOE_GOLD),
            ToolStatus::Ok => ("✓", STATUS_SUCCESS),
            ToolStatus::Error => ("✗", STATUS_ERROR),
            ToolStatus::Denied => ("⊘", STATUS_ERROR),
        };
        lines.push(Line::from(vec![
            Span::styled("  ┃ ", Style::default().fg(color)),
            Span::styled(
                format!("{icon} {} ", card.name),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                card.args_summary.clone(),
                Style::default().fg(INK_SECONDARY),
            ),
            match card.duration_ms {
                Some(ms) => Span::styled(format!("  [{ms}ms]"), Style::default().fg(TRACK_BLUE)),
                None => Span::raw(""),
            },
        ]));
        if !card.output.is_empty() {
            let preview: String = card.output.chars().take(200).collect();
            lines.push(Line::from(vec![
                Span::styled("  ┃   ", Style::default().fg(color)),
                Span::styled(preview, Style::default().fg(INK_SECONDARY)),
            ]));
        }
        lines.push(Line::raw(""));
    }

    if lines.is_empty() {
        lines.push(Line::from(vec![
            Span::styled(" ★ ", Style::default().fg(HORSESHOE_GOLD)),
            Span::styled(
                "输入任务开始对话；Esc 取消进行中的任务，/reset 清空多轮上下文，Ctrl+C 退出。",
                Style::default().fg(INK_SECONDARY),
            ),
        ]));
    }

    let total = lines.len() as u16;
    let height = area.height.saturating_sub(2);
    let scroll = app.scroll.min(total.saturating_sub(height));

    let para = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(BORDER_DEFAULT))
                .style(Style::default().bg(DEEP_NAVY))
                .title(Span::styled(
                    " ★ 会话 ",
                    Style::default().fg(TRACK_BLUE).add_modifier(Modifier::BOLD),
                )),
        )
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0));
    f.render_widget(para, area);
}

fn render_input(f: &mut Frame, area: Rect, app: &App) {
    let cursor_pos = app.cursor as u16;
    let input = Paragraph::new(app.input.as_str())
        .style(Style::default().bg(JOCKEY_INDIGO).fg(INK_PRIMARY))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(BORDER_STRONG))
                .style(Style::default().bg(JOCKEY_INDIGO))
                .title(Span::styled(
                    " ✎ 输入 ",
                    Style::default()
                        .fg(HORSESHOE_GOLD)
                        .add_modifier(Modifier::BOLD),
                )),
        );
    f.render_widget(input, area);
    f.set_cursor_position((
        area.x + 1 + cursor_pos.min(area.width.saturating_sub(2)),
        area.y + 1,
    ));
}

fn render_status(f: &mut Frame, area: Rect, app: &App) {
    let (status, status_color) = match app.status {
        AppStatus::Idle => (" ● 空闲 ", STATUS_SUCCESS),
        AppStatus::Thinking => (" ⟳ 思考中… ", HORSESHOE_GOLD),
        AppStatus::RunningTools => (" ⚙ 执行工具… ", TRACK_BLUE),
    };
    let approval = if app.pending_approval.is_some() {
        " ｜ ★ 等待审批（y 批准 / a 本次放行 / n 拒绝 / e 编辑）"
    } else {
        ""
    };
    let notice = app
        .notice
        .as_deref()
        .map(|n| format!(" ｜ {n}"))
        .unwrap_or_default();
    let line = Line::from(vec![
        Span::styled(
            status,
            Style::default()
                .bg(BADGE_INDIGO)
                .fg(status_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" ｜ {}", app.usage.format_compact()),
            Style::default().fg(HORSESHOE_GOLD),
        ),
        Span::styled(
            approval,
            Style::default().fg(STAR_PINK).add_modifier(Modifier::BOLD),
        ),
        Span::styled(notice, Style::default().fg(INK_SECONDARY)),
    ]);
    f.render_widget(
        Paragraph::new(line).style(Style::default().bg(JOCKEY_INDIGO)),
        area,
    );
}

fn render_approval_dialog(f: &mut Frame, app: &App) {
    let Some(pending) = &app.pending_approval else {
        return;
    };
    let area = centered_rect(72, 44, f.area());
    f.render_widget(Clear, area);

    let (title, body_lines) = if let Some(buffer) = &pending.edit_buffer {
        let mut lines = vec![
            Line::from(vec![
                Span::styled("工具: ", Style::default().fg(INK_SECONDARY)),
                Span::styled(
                    pending.request.tool.clone(),
                    Style::default().fg(TRACK_BLUE).add_modifier(Modifier::BOLD),
                ),
                Span::styled("  目标: ", Style::default().fg(INK_SECONDARY)),
                Span::styled(
                    pending.request.target.clone(),
                    Style::default().fg(HORSESHOE_GOLD),
                ),
            ]),
            Line::raw(""),
            Line::from(Span::styled(
                "编辑参数 JSON（Enter 提交，Esc 返回 y/n）：",
                Style::default().fg(TRACK_BLUE),
            )),
        ];
        for l in buffer.lines() {
            lines.push(Line::styled(
                l.to_string(),
                Style::default().fg(INK_PRIMARY),
            ));
        }
        if let Some(err) = &pending.edit_error {
            lines.push(Line::from(Span::styled(
                err.clone(),
                Style::default().fg(STATUS_ERROR),
            )));
        }
        (" ★ 审批 · 编辑参数 ", lines)
    } else {
        let lines = vec![
            Line::from(vec![
                Span::styled("工具: ", Style::default().fg(INK_SECONDARY)),
                Span::styled(
                    pending.request.tool.clone(),
                    Style::default().fg(TRACK_BLUE).add_modifier(Modifier::BOLD),
                ),
                Span::styled("   权限: ", Style::default().fg(INK_SECONDARY)),
                Span::styled(
                    pending.request.permission.as_str(),
                    Style::default().fg(STAR_PINK),
                ),
            ]),
            Line::from(vec![
                Span::styled("目标: ", Style::default().fg(INK_SECONDARY)),
                Span::styled(
                    pending.request.target.clone(),
                    Style::default()
                        .fg(HORSESHOE_GOLD)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::raw(""),
            Line::from(Span::styled("参数:", Style::default().fg(INK_SECONDARY))),
            Line::styled(
                pending.request.args.to_string(),
                Style::default().fg(INK_PRIMARY),
            ),
            Line::raw(""),
            Line::from(vec![
                Span::styled(
                    " y ",
                    Style::default()
                        .bg(STATUS_SUCCESS)
                        .fg(Color::Black)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" 批准   ", Style::default().fg(INK_PRIMARY)),
                Span::styled(
                    " a ",
                    Style::default()
                        .bg(HORSESHOE_GOLD)
                        .fg(Color::Black)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" 本次放行   ", Style::default().fg(INK_PRIMARY)),
                Span::styled(
                    " n ",
                    Style::default()
                        .bg(STATUS_ERROR)
                        .fg(Color::Black)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" 拒绝   ", Style::default().fg(INK_PRIMARY)),
                Span::styled(
                    " e ",
                    Style::default()
                        .bg(TRACK_BLUE)
                        .fg(Color::Black)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" 编辑参数", Style::default().fg(INK_PRIMARY)),
            ]),
        ];
        (" ★ 审批请求 ", lines)
    };

    let para = Paragraph::new(body_lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(HORSESHOE_GOLD))
                .style(Style::default().bg(JOCKEY_INDIGO))
                .title(Span::styled(
                    title,
                    Style::default()
                        .fg(HORSESHOE_GOLD)
                        .add_modifier(Modifier::BOLD),
                )),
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

#[cfg(test)]
mod tests {
    use super::*;
    use jojo_kernel::approval::ApprovalRequest;
    use jojo_kernel::react::AgentEvent;
    use jojo_llm::{ToolCall, Usage};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn render_to_string(app: &App) -> String {
        let backend = TestBackend::new(100, 28);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, app)).unwrap();
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            let mut x = 0;
            while x < buf.area.width {
                let sym = buf[(x, y)].symbol();
                out.push_str(sym);
                let is_cjk = sym.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c));
                x += if is_cjk { 2 } else { 1 };
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_johnny_style_idle_and_chat_and_approval() {
        let mut app = App::new();
        let idle = render_to_string(&app);
        assert!(idle.contains("JOJO"));
        assert!(idle.contains("STEEL BALL RUN"));

        app.apply(&AgentEvent::Token("你好，这是测试。".into()));
        app.apply(&AgentEvent::ToolStart {
            call: ToolCall {
                id: "c1".into(),
                name: "read".into(),
                arguments: r#"{"path":"a.txt"}"#.into(),
            },
            permission: jojo_kernel::Permission::ReadOnly,
            needs_approval: false,
        });
        app.apply(&AgentEvent::Usage(Usage {
            prompt_tokens: 100,
            completion_tokens: 20,
            total_tokens: 120,
            cached_tokens: 64,
            reasoning_tokens: 0,
        }));
        let active = render_to_string(&app);
        assert!(active.contains("★ jojo"));
        assert!(active.contains("read"));
        assert!(active.contains("cached=64"));

        let (tx, _rx) = tokio::sync::oneshot::channel();
        app.push_approval(crate::app::PendingApproval {
            request: ApprovalRequest {
                tool: "shell".into(),
                target: "echo hi".into(),
                permission: jojo_kernel::Permission::Exec,
                args: serde_json::json!({"command": "echo hi"}),
            },
            tx,
            edit_buffer: None,
            edit_error: None,
        });
        let modal = render_to_string(&app);
        assert!(modal.contains("审批请求"));
        assert!(modal.contains("本次放行"));
    }
}
