//! GUI 纯逻辑测试（不需要开窗口）：共享会话归约 + 参数摘要 + 自动截图钩子 + GPUI TestAppContext。

use crate::app::{LineRole, ToolStatus, new_gui_session};

use jojo_kernel::react::AgentEvent;
use jojo_kernel::{Permission, ToolOutput};
use jojo_llm::ToolCall;

fn call(id: &str, name: &str, args: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments: args.into(),
    }
}

fn new_conv() -> jojo_app::SessionState {
    new_gui_session("mock", "mock-model")
}

#[test]
fn tokens_accumulate_into_one_assistant_line() {
    let mut conv = new_conv();
    assert!(conv.apply_agent_event(&AgentEvent::Token("你".into())));
    assert!(conv.apply_agent_event(&AgentEvent::Token("好".into())));
    assert_eq!(conv.lines.len(), 1);
    assert_eq!(conv.lines[0].role, LineRole::Assistant);
    assert_eq!(conv.lines[0].text, "你好");
}

#[test]
fn token_after_user_line_starts_new_assistant_line() {
    let mut conv = new_conv();
    conv.push_user("问题");
    conv.apply_agent_event(&AgentEvent::Token("答案".into()));
    assert_eq!(conv.lines.len(), 2);
    assert_eq!(conv.lines[0].role, LineRole::User);
    assert_eq!(conv.lines[1].role, LineRole::Assistant);
}

#[test]
fn tool_lifecycle_updates_card() {
    let mut conv = new_conv();
    conv.apply_agent_event(&AgentEvent::ToolStart {
        call: call("c1", "read", r#"{"path":"a.txt"}"#),
        permission: Permission::ReadOnly,
        needs_approval: false,
    });
    assert_eq!(conv.tools.len(), 1);
    assert_eq!(conv.tools[0].status, ToolStatus::Running);

    conv.apply_agent_event(&AgentEvent::ToolEnd {
        id: "c1".into(),
        name: "read".into(),
        output: ToolOutput::text("文件内容"),
        duration_ms: 12,
    });
    assert_eq!(conv.tools[0].status, ToolStatus::Ok);
    assert_eq!(conv.tools[0].output, "文件内容");
    assert_eq!(conv.tools[0].duration_ms, Some(12));
}

#[test]
fn failed_tool_marks_card_error() {
    let mut conv = new_conv();
    conv.apply_agent_event(&AgentEvent::ToolStart {
        call: call("c1", "shell", r#"{"command":"false"}"#),
        permission: Permission::Exec,
        needs_approval: true,
    });
    conv.apply_agent_event(&AgentEvent::ToolEnd {
        id: "c1".into(),
        name: "shell".into(),
        output: ToolOutput::error("退出码 1"),
        duration_ms: 5,
    });
    assert_eq!(conv.tools[0].status, ToolStatus::Error);
}

#[test]
fn failed_event_adds_system_line() {
    let mut conv = new_conv();
    conv.apply_agent_event(&AgentEvent::Failed {
        error: "超时".into(),
    });
    assert_eq!(conv.lines.len(), 1);
    assert_eq!(conv.lines[0].role, LineRole::System);
    assert!(conv.lines[0].text.contains("超时"));
}

#[test]
fn clear_tools_resets_cards_but_keeps_lines() {
    let mut conv = new_conv();
    conv.push_user("hi");
    conv.apply_agent_event(&AgentEvent::ToolStart {
        call: call("c1", "read", "{}"),
        permission: Permission::ReadOnly,
        needs_approval: false,
    });
    conv.clear_tools();
    assert!(conv.tools.is_empty());
    assert_eq!(conv.lines.len(), 1);
}

#[test]
fn tool_output_preview_is_truncated() {
    let mut conv = new_conv();
    conv.apply_agent_event(&AgentEvent::ToolStart {
        call: call("c1", "read", "{}"),
        permission: Permission::ReadOnly,
        needs_approval: false,
    });
    conv.apply_agent_event(&AgentEvent::ToolEnd {
        id: "c1".into(),
        name: "read".into(),
        output: ToolOutput::text("x".repeat(1000)),
        duration_ms: 1,
    });
    assert_eq!(conv.tools[0].output.chars().count(), 400);
}

#[test]
fn summarize_args_compacts_and_truncates() {
    assert_eq!(
        crate::summarize_args(r#"{"path": "a.txt"}"#),
        r#"{"path":"a.txt"}"#
    );
    let long = format!(r#"{{"text":"{}"}}"#, "x".repeat(300));
    let summary = crate::summarize_args(&long);
    assert!(summary.ends_with('…'));
    assert!(summary.chars().count() <= 101);
}

#[test]
fn shot_hook_is_disabled_by_default() {
    let hook = crate::shot::ShotHook::default();
    assert!(!hook.enabled());
    assert_eq!(hook.window_size(), [1180., 780.]);
}

#[tokio::test]
async fn bridge_finishes_after_last_token_and_accepts_a_second_turn() {
    use crate::bridge::{Bridge, UiEvent};
    use jojo_app::Host;
    use jojo_llm::MockProvider;
    let dir = tempfile::tempdir().unwrap();
    let answers = [
        "连续的分片不能拆成几条消息".repeat(360),
        "第二轮的回复".to_string(),
    ];
    let host = Host::offline(
        dir.path(),
        MockProvider::with_replies("mock", answers.to_vec()).chunk_size(1),
    );
    let mut bridge = Bridge::start(host);
    let mut conversation = new_conv();
    for (i, answer) in answers.iter().enumerate() {
        conversation.begin_turn("请解释", true);
        bridge.submit("请解释");
        loop {
            let event =
                tokio::time::timeout(std::time::Duration::from_secs(5), bridge.events.recv())
                    .await
                    .unwrap()
                    .unwrap();
            let finished = matches!(&event, UiEvent::TurnFinished { error: None });
            conversation.apply_session_event(event);
            if finished {
                break;
            }
        }
        assert_eq!(conversation.lines.len(), (i + 1) * 2);
        let last = conversation.lines.last().unwrap();
        assert_eq!(&last.text, answer);
        assert!(!last.streaming && !conversation.is_busy());
    }
}

#[tokio::test]
async fn reconfigure_stays_in_the_offline_workspace_and_preserves_the_script() {
    use crate::bridge::{Bridge, UiCommand, UiEvent};
    let dir = tempfile::tempdir().unwrap();
    let host = jojo_app::Host::offline(
        dir.path(),
        jojo_llm::MockProvider::with_replies("mock", vec!["保留的脚本".into()]),
    );
    let mut bridge = Bridge::start(host);
    bridge.send(UiCommand::Reconfigure);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut text = String::new();
        loop {
            match bridge.events.recv().await.unwrap() {
                UiEvent::Reconfigured { provider, model } => {
                    assert_eq!((provider.as_str(), model.as_str()), ("mock", "offline"));
                    assert_eq!(bridge.active_host.borrow().workspace(), dir.path());
                    bridge.submit("继续");
                }
                UiEvent::Agent(AgentEvent::Token(chunk)) => text.push_str(&chunk),
                UiEvent::TurnFinished { error } => {
                    assert!(error.is_none());
                    assert_eq!(text, "保留的脚本");
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gui_bridge_reopens_persisted_workflow_and_denies_on_dropped_prompt() {
    use crate::bridge::Bridge;
    use jojo_app::work::{WorkCommand, WorkEvent, WorkOutcome};
    let dir = tempfile::tempdir().unwrap();
    let host = jojo_app::Host::offline(
        dir.path(),
        jojo_llm::MockProvider::with_replies(
            "mock",
            vec!["1. 观察".into(), "报告".into(), "VERDICT: PASS".into()],
        ),
    );
    let bridge = Bridge::start(host.clone());
    let first = WorkCommand::Run {
        id: "lab".into(),
        title: "实验".into(),
        source: "测量".into(),
        goal: false,
    };
    let second = WorkCommand::Resume {
        id: "lab".into(),
        goal: false,
    };
    for (cmd, approve) in [(first, false), (second, true)] {
        let mut events = bridge.work.submit(&host, cmd).unwrap();
        let result = loop {
            match tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
                .await
                .unwrap()
                .unwrap()
            {
                WorkEvent::Checkpoint(cp) if approve => cp.reply.send(true).unwrap(),
                WorkEvent::Checkpoint(cp) => drop(cp),
                WorkEvent::Finished(outcome) => break outcome.unwrap(),
                _ => {}
            }
        };
        assert_eq!(matches!(result, WorkOutcome::Archived), approve);
        let snapshot = host.workflow_snapshot("lab").unwrap();
        assert_eq!(snapshot.meta.paused, !approve);
        assert_eq!(snapshot.versions("plan").len(), 1);
    }
}

#[test]
fn johnny_style_palettes_and_tones() {
    use crate::theme::{ThemeMode, Tone};
    let light = ThemeMode::Light.palette();
    let dark = ThemeMode::Dark.palette();
    assert_eq!(ThemeMode::Light.toggle(), ThemeMode::Dark);
    assert_eq!(ThemeMode::Dark.toggle(), ThemeMode::Light);
    // 暖纸白 vs 午夜靛蓝
    assert_ne!(light.surface_page, dark.surface_page);
    let expected_light: gpui::Hsla = gpui::rgb(0xFB_F7_EF).into();
    let expected_dark: gpui::Hsla = gpui::rgb(0x0C_15_30).into();
    assert_eq!(light.surface_page, expected_light);
    assert_eq!(dark.surface_page, expected_dark);
    // 各 Tone 颜色可生成
    for tone in [
        Tone::Blue,
        Tone::Pink,
        Tone::Gold,
        Tone::Navy,
        Tone::Ghost,
        Tone::Success,
        Tone::Error,
    ] {
        let (_fill, _stroke, _ink) = tone.colors(&light);
        let (_fill, _stroke, _ink) = tone.colors(&dark);
    }
}

#[gpui::test]
async fn gpui_test_context_updates_entity(cx: &mut gpui::TestAppContext) {
    use gpui::AppContext as _;
    struct State(usize);
    let entity = cx.new(|_| State(0));
    entity.update(cx, |s, cx| {
        s.0 += 1;
        cx.notify();
    });
    assert_eq!(entity.read_with(cx, |s, _| s.0), 1);
}

#[tokio::test]
async fn bridge_apply_switches_provider_model_and_workspace_and_rejects_invalid_config() {
    use crate::bridge::{Bridge, UiCommand, UiEvent};
    let dir1 = tempfile::tempdir().unwrap();
    let dir2 = tempfile::tempdir().unwrap();
    let host = jojo_app::Host::offline(dir1.path(), jojo_llm::MockProvider::new("mock"));
    let mut bridge = Bridge::start(host);

    // 1. 合法切换：更新 provider/model/workspace 并收到 Reconfigured
    let good = jojo_app::Config {
        provider: Some("mock".into()),
        model: Some("custom-offline".into()),
        workspace: Some(dir2.path().display().to_string()),
        ..Default::default()
    };
    bridge.send(UiCommand::Apply {
        config: Box::new(good),
        workspace: dir2.path().to_path_buf(),
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let UiEvent::Reconfigured { provider, model } = bridge.events.recv().await.unwrap() {
                assert_eq!(provider, "mock");
                assert_eq!(model, "custom-offline");
                assert_eq!(bridge.active_host.borrow().workspace(), dir2.path());
                break;
            }
        }
    })
    .await
    .unwrap();

    // 2. 非法切换（openai 缺 key）：保留原 host 并发出错误 Notice
    let bad = jojo_app::Config {
        provider: Some("openai".into()),
        ..Default::default()
    };
    bridge.send(UiCommand::Apply {
        config: Box::new(bad),
        workspace: dir1.path().to_path_buf(),
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let UiEvent::Notice(msg) = bridge.events.recv().await.unwrap()
                && msg.contains("应用配置失败")
            {
                assert_eq!(bridge.active_host.borrow().workspace(), dir2.path());
                assert_eq!(bridge.active_host.borrow().provider_name(), "mock");
                break;
            }
        }
    })
    .await
    .unwrap();
}
