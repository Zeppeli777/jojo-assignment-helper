//! 所有用例只读写临时工作区，使用同一份脚本驱动真实引擎与费曼会话。
use std::time::Duration;

use jojo_app::work::{
    ArtifactDiff, ChangeKind, CoachEvent, CoachState, MasterySnapshot, NodeStatus, WorkClient,
    WorkCommand, WorkEvent, WorkOutcome, work_channel,
};
use jojo_app::{ArtifactStore, ConceptOutcome, Decision, Host, Phase};
use jojo_llm::{MockProvider, MockReply, ToolCall};
use tokio::sync::mpsc::UnboundedReceiver;

fn fixture(script: &[&str]) -> (tempfile::TempDir, Host) {
    let dir = tempfile::tempdir().unwrap();
    let provider =
        MockProvider::with_replies("mock", script.iter().map(|s| s.to_string()).collect())
            .chunk_size(2);
    let host = Host::offline(dir.path(), provider);
    (dir, host)
}

fn client() -> WorkClient {
    let (client, worker) = work_channel();
    tokio::spawn(worker.run(|| {}));
    client
}

fn run(goal: bool) -> WorkCommand {
    WorkCommand::Run {
        id: "hw".into(),
        source: "# 传感器实验\n计算误差".into(),
        title: "".into(),
        goal,
    }
}

fn resume() -> WorkCommand {
    WorkCommand::Resume {
        id: "hw".into(),
        goal: false,
    }
}

async fn next(rx: &mut UnboundedReceiver<WorkEvent>) -> WorkEvent {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("事件超时")
        .expect("事件流意外关闭")
}

#[test]
fn queries_never_create_workspace_or_invalid_assignments() {
    let (dir, host) = fixture(&[]);
    for id in ["missing", ".", "..", "C:", "../a", "a/b", ""] {
        assert!(host.workflow_snapshot(id).is_err());
        assert!(host.mastery_snapshot(id).is_err());
        assert!(host.teach_snapshot(id).is_err());
    }
    assert_eq!(host.assignments().unwrap(), Vec::<String>::new());
    assert!(!dir.path().join(".jojo").exists());
}

#[test]
fn line_diff_table() {
    for (old, new, add, remove) in [
        ("", "", 0, 0),
        ("一\r\n二", "一\n二", 0, 0),
        ("一", "一\n", 1, 1),
        ("", "🙂\n\n", 2, 0),
        ("a\nb\n", "", 0, 2),
        ("甲\n中\n丙", "甲\n乙\n丙", 1, 1),
    ] {
        let diff = ArtifactDiff::between(old, new);
        assert_eq!(
            (diff.added, diff.removed),
            (add, remove),
            "{old:?} -> {new:?}"
        );
        for (deleted, text) in [(ChangeKind::Insert, old), (ChangeKind::Delete, new)] {
            let actual = diff
                .lines
                .iter()
                .filter(|line| line.kind != deleted)
                .map(|line| line.text.as_str())
                .collect::<String>();
            assert_eq!(actual, text.replace("\r\n", "\n"));
        }
    }
}

#[test]
fn arbitrary_versions_are_read_only_and_scoped() {
    let (dir, host) = fixture(&[]);
    let mut store = ArtifactStore::init(dir.path(), "hw", "实验", "计算").unwrap();
    for text in ["原始\n数据", "中间稿", "原始\n结论"] {
        store.save_artifact("report", "md", text).unwrap();
    }
    store.save_artifact("review", "md", "合格").unwrap();
    let snap = host.workflow_snapshot("hw").unwrap();
    assert_eq!(snap.versions("report").len(), 3);
    assert!(
        snap.comparison("plan").is_none(),
        "规划审批不应展示报告差异"
    );
    let (old, new) = snap.comparison("review").unwrap();
    assert_eq!((old.version, new.version), (2, 3));
    assert_eq!(host.artifact_text("hw", old).unwrap(), "中间稿");
    let diff = host.artifact_diff("hw", "report", 1, 3).unwrap();
    assert_eq!(diff.lines[1].old_line, Some(2));
    assert_eq!(diff.lines[2].new_line, Some(2));
    assert!(host.artifact_diff("hw", "report", 1, 1).is_err());
    assert!(host.artifact_diff("hw", "report", 1, 4).is_err());
    let mut forged = old.clone();
    forged.name = "../forged".into();
    assert!(host.artifact_text("hw", &forged).is_err());
    assert_eq!(store.list(), snap.artifacts);
}

#[tokio::test]
async fn workflow_approval_and_goal_table() {
    for (goal, expected) in [(false, vec!["plan", "review"]), (true, vec!["review"])] {
        let (_dir, host) = fixture(&["1. 校准", "实验结果", "VERDICT: PASS"]);
        let client = client();
        let mut rx = client.submit(&host, run(goal)).unwrap();
        let mut checkpoints = vec![];
        let mut nodes = vec![];
        loop {
            match next(&mut rx).await {
                WorkEvent::NodeStarted { id, .. } => nodes.push(id),
                WorkEvent::Checkpoint(p) => {
                    assert!(p.summary.contains(&p.output));
                    checkpoints.push(p.node);
                    p.reply.send(true).unwrap();
                }
                WorkEvent::Finished(result) => {
                    assert_eq!(result.unwrap(), WorkOutcome::Archived);
                    break;
                }
                e => panic!("{e:?}"),
            }
        }
        assert_eq!(nodes, ["plan", "solve", "review"]);
        assert_eq!(checkpoints, expected);
        let snap = host.workflow_snapshot("hw").unwrap();
        assert_eq!(snap.meta.phase, Phase::Archived);
        assert_eq!(snap.meta.title, "传感器实验");
        assert_eq!(snap.nodes[3].status, NodeStatus::Skipped);
        for cmd in [run(false), resume()] {
            let mut rx = client.submit(&host, cmd).unwrap();
            assert!(matches!(next(&mut rx).await, WorkEvent::Finished(Err(_))));
        }
    }
}

#[tokio::test]
async fn decline_or_drop_then_resume_does_not_skip_final_approval() {
    for explicit in [true, false] {
        let (_dir, host) = fixture(&["计划", "报告", "VERDICT: PASS"]);
        let client = client();
        let mut rx = client.submit(&host, run(true)).unwrap();
        let prompt = loop {
            if let WorkEvent::Checkpoint(p) = next(&mut rx).await {
                break p;
            }
        };
        if explicit {
            prompt.reply.send(false).unwrap();
        } else {
            drop(prompt.reply);
        }
        assert!(matches!(
            next(&mut rx).await,
            WorkEvent::Finished(Ok(WorkOutcome::Paused(_)))
        ));
        let snap = host.workflow_snapshot("hw").unwrap();
        assert!(snap.meta.paused && snap.meta.checkpoint.is_some());
        assert_eq!(snap.nodes[2].status, NodeStatus::AwaitingApproval);
        let mut rx = client.submit(&host, resume()).unwrap();
        let WorkEvent::Checkpoint(again) = next(&mut rx).await else {
            panic!("漏掉终检")
        };
        assert_eq!(again.summary, prompt.summary);
        again.reply.send(true).unwrap();
        assert!(matches!(
            next(&mut rx).await,
            WorkEvent::Finished(Ok(WorkOutcome::Archived))
        ));
        assert_eq!(
            host.workflow_snapshot("hw").unwrap().artifacts,
            snap.artifacts
        );
    }
}

#[tokio::test]
async fn changes_during_approval_require_a_new_decision() {
    for (name, append) in [
        ("review", false),
        ("review", true),
        ("report", false),
        ("report", true),
    ] {
        let (dir, host) = fixture(&["规划", "报告", "VERDICT: PASS"]);
        let client = client();
        let mut rx = client.submit(&host, run(true)).unwrap();
        let prompt = loop {
            if let WorkEvent::Checkpoint(p) = next(&mut rx).await {
                break p;
            }
        };
        let mut editor = ArtifactStore::open(dir.path(), "hw").unwrap();
        if append {
            editor.save_artifact(name, "md", "修订内容").unwrap();
        } else {
            editor.upsert_artifact(name, "md", "修订内容").unwrap();
        }
        prompt.reply.send(true).unwrap();
        assert!(
            matches!(next(&mut rx).await, WorkEvent::Finished(Err(e)) if e.contains("重新审阅"))
        );
        let snapshot = host.workflow_snapshot("hw").unwrap();
        assert!(snapshot.meta.paused && !snapshot.meta.phase.is_terminal());
        let mut rx = client.submit(&host, resume()).unwrap();
        let WorkEvent::Checkpoint(p) = next(&mut rx).await else {
            panic!("未重新审批")
        };
        assert!(p.summary.contains(if name == "review" {
            "修订内容"
        } else {
            "VERDICT: PASS"
        }));
        let checkpoint = host
            .workflow_snapshot("hw")
            .unwrap()
            .meta
            .checkpoint
            .unwrap();
        assert_eq!(
            checkpoint.artifact.version,
            if append && name == "review" { 2 } else { 1 }
        );
        p.reply.send(true).unwrap();
        assert!(matches!(
            next(&mut rx).await,
            WorkEvent::Finished(Ok(WorkOutcome::Archived))
        ));
        assert_eq!(
            host.workflow_snapshot("hw").unwrap().artifacts,
            snapshot.artifacts
        );
    }
}

#[tokio::test]
async fn teaching_maps_multiple_frames_and_rejects_stale_confirmation() {
    let (dir, host) = fixture(&[]);
    let mut store = ArtifactStore::init(dir.path(), "hw", "示波器", "实验").unwrap();
    store
        .save_artifact("plan", "md", "1. 接线：按图连接\n2. 测量")
        .unwrap();
    store.save_screenshot(b"1").unwrap();
    store.save_screenshot(b"2").unwrap();
    std::fs::write(store.screenshots_dir().join("01-trajectory.png"), b"trail").unwrap();
    store.save_artifact("teaching-record", "md",
        "## 1. 接线\n- 演示：选中输入端\n  - 截图：C:\\old\\01-step.png\n  - 截图：/old/02-step.png\n  - 截图：../other.png\n").unwrap();
    let before = host.teach_snapshot("hw").unwrap();
    assert_eq!(
        before.history,
        ["01-step.png", "02-step.png", "01-trajectory.png"]
    );
    assert_eq!(
        before.lessons[0].screenshots,
        ["01-step.png", "02-step.png"]
    );
    assert!(before.lessons[1].screenshots.is_empty());
    assert_eq!(
        before.lessons[0].trajectory.as_deref(),
        Some("01-trajectory.png")
    );
    assert_eq!(host.lesson_image("hw", "02-step.png").unwrap(), b"2");
    assert!(host.lesson_image("hw", "../other.png").is_err());
    let client = client();
    for (index, ok) in [(1, false), (0, true), (0, false), (1, true)] {
        let mut rx = client
            .submit(
                &host,
                WorkCommand::ConfirmStep {
                    id: "hw".into(),
                    index,
                    step: before.lessons[index].step.clone(),
                },
            )
            .unwrap();
        if ok {
            assert!(matches!(next(&mut rx).await, WorkEvent::LessonSaved(_)));
        }
        let WorkEvent::Finished(result) = next(&mut rx).await else {
            panic!()
        };
        assert_eq!(result.is_ok(), ok);
    }
    let after = host.teach_snapshot("hw").unwrap();
    assert_eq!(after.next(), None);
    assert_eq!(after.completed(), 2);
    assert!(after.record.contains("选中输入端"));
    assert_eq!(store.versions("teach-progress").len(), 1);
}

#[tokio::test]
async fn streamed_coach_handles_followups_cap_and_reopening() {
    let (dir, host) = fixture(&[
        "1. 信噪比：信号功率\n2. 采样率：采样频次",
        "【追问】分母是什么？\nJUDGMENT: GAPS",
        "【点评】正确\nJUDGMENT: MASTERED",
        "缺少单位\nJUDGMENT: GAPS",
        "仍不正确\nJUDGMENT: GAPS",
        "=== CARD: 信噪比 ===\n# 功率\n=== CARD: 采样率 ===\n# 单位",
    ]);
    let mut store = ArtifactStore::init(dir.path(), "hw", "测量", "测量").unwrap();
    store.save_artifact("report", "md", "正文").unwrap();
    let client = client();
    let mut rx = client
        .submit(
            &host,
            WorkCommand::Mastery {
                id: "hw".into(),
                max_followups: Some(2),
                reextract: false,
            },
        )
        .unwrap();
    let mut state = CoachState::default();
    let mut snapshot = MasterySnapshot::default();
    let mut chunks = 0;
    loop {
        match next(&mut rx).await {
            WorkEvent::Coach(event) => {
                chunks += usize::from(matches!(&event, CoachEvent::Delta(_)));
                if let CoachEvent::Message(text) = &event
                    && !state.streaming.is_empty()
                {
                    assert_eq!(text, &state.streaming);
                }
                state.apply(event, &mut snapshot);
                if state.waiting() {
                    assert!(!state.reply(Some("  ")));
                    assert!(state.reply(Some("我的解释")));
                    assert!(!state.reply(Some("重复")));
                }
            }
            WorkEvent::Finished(result) => {
                assert_eq!(
                    result.unwrap(),
                    WorkOutcome::Reviewed {
                        mastered: 1,
                        total: 2
                    }
                );
                break;
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(chunks > 4);
    assert_eq!(state.turns.len(), 5);
    let after = host.mastery_snapshot("hw").unwrap();
    assert_eq!(after.results, snapshot.results);
    assert_eq!(after.mastered(), 1);
    assert_eq!(
        after.results[1].outcome,
        ConceptOutcome::Stuck { followups: 2 }
    );
    assert_eq!(after.cards, [Some("# 功率".into()), Some("# 单位".into())]);
    assert!(after.report.unwrap().contains("追问到上限"));
    assert_eq!(after.transcript.unwrap().matches("我的解释").count(), 4);
}

#[tokio::test]
async fn goal_does_not_combine_tool_approval_and_final_review() {
    for (decision, content) in [
        (Decision::Deny, None),
        (Decision::Approve, Some("原文")),
        (
            Decision::Edit(serde_json::json!({"path":"note.txt","content":"修改"})),
            Some("修改"),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let host = Host::offline(
            dir.path(),
            MockProvider::with_script(
                "mock",
                vec![
                    "1. 规划".into(),
                    MockReply::Calls {
                        text: String::new(),
                        calls: vec![ToolCall {
                            id: "write-1".into(),
                            name: "write".into(),
                            arguments: r#"{"path":"note.txt","content":"原文"}"#.into(),
                        }],
                    },
                    "解答".into(),
                    "VERDICT: PASS".into(),
                ],
            ),
        );
        let client = client();
        let mut rx = client.submit(&host, run(true)).unwrap();
        let mut prompts = vec![];
        loop {
            match next(&mut rx).await {
                WorkEvent::Approval(p) => {
                    prompts.push(p.request.tool);
                    p.reply.send(decision.clone()).unwrap();
                }
                WorkEvent::Checkpoint(p) => {
                    prompts.push(p.node);
                    p.reply.send(true).unwrap();
                }
                WorkEvent::Finished(result) => {
                    assert_eq!(result.unwrap(), WorkOutcome::Archived);
                    break;
                }
                WorkEvent::NodeStarted { .. } => {}
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(prompts, ["write", "review"]);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("note.txt"))
                .ok()
                .as_deref(),
            content
        );
    }
}

#[tokio::test]
async fn early_exit_never_exposes_cards_from_a_previous_round() {
    let (dir, host) = fixture(&["=== CARD: 热量 ===\n# 本轮"]);
    let mut store = ArtifactStore::init(dir.path(), "hw", "热学", "热学").unwrap();
    store
        .save_artifact(
            "concepts",
            "json",
            r#"[{"name":"热量","note":""},{"name":"温度","note":""}]"#,
        )
        .unwrap();
    for name in ["card-01", "card-02", "mastery-report"] {
        store.save_artifact(name, "md", "上一轮").unwrap();
    }
    let mut snapshot = host.mastery_snapshot("hw").unwrap();
    assert_eq!(snapshot.cards.len(), 2);
    assert_eq!(snapshot.report.as_deref(), Some("上一轮"));
    let mut state = CoachState::default();
    let client = client();
    let mut rx = client
        .submit(
            &host,
            WorkCommand::Mastery {
                id: "hw".into(),
                max_followups: Some(0),
                reextract: false,
            },
        )
        .unwrap();
    loop {
        match next(&mut rx).await {
            WorkEvent::Coach(event) => {
                state.apply(event, &mut snapshot);
                if state.waiting() {
                    for current in [&snapshot, &host.mastery_snapshot("hw").unwrap()] {
                        assert_eq!(current.cards, [None, None]);
                        assert!(current.report.is_none());
                    }
                    assert!(state.reply(None));
                }
            }
            WorkEvent::Finished(result) => {
                assert_eq!(
                    result.unwrap(),
                    WorkOutcome::Reviewed {
                        mastered: 0,
                        total: 2
                    }
                );
                break;
            }
            other => panic!("{other:?}"),
        }
    }
    let after = host.mastery_snapshot("hw").unwrap();
    assert_eq!(after.cards, [Some("# 本轮".into()), None]);
    assert!(after.report.unwrap().contains("中途退出"));
    assert_eq!(after.results[0].outcome, ConceptOutcome::Abandoned);
}
