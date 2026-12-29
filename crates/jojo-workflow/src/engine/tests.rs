//! WorkflowEngine 集成测试：流水线推进、打回循环、卡点暂停/恢复、强杀断点恢复与 Vault 联动。

use std::sync::Arc;

use async_trait::async_trait;
use jojo_kernel::approval::ApprovalGateway;
use jojo_kernel::artifact::ArtifactStore;
use jojo_kernel::react::{AgentEvent, EventBus};
use jojo_kernel::{AutoApprove, Phase, Vault};
use jojo_llm::{MockProvider, MockReply, Provider, ToolCall};
use jojo_tools::ShellBackend;

use crate::definition::WorkflowDefinition;

use super::*;

fn scripted(script: Vec<MockReply>) -> Arc<MockProvider> {
    Arc::new(MockProvider::with_script("mock", script))
}

fn call(id: &str, name: &str, args: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments: args.into(),
    }
}

/// 三节点流水线：analyze → review(loop_to: revise, cap 1) → revise(loop_to: review)。
/// 首节点必须是 Analyzing（Draft 的唯一合法出口）。
fn loop_def() -> WorkflowDefinition {
    WorkflowDefinition::from_yaml(
        r#"
name: mini
nodes:
  - id: analyze
    role: solver
    phase: analyzing
    tools: []
    inputs: [assignment]
    outputs: [draft]
  - id: review
    role: reviewer
    phase: reviewing
    tools: []
    inputs: [draft]
    outputs: [review]
    loop_to: revise
    max_revisions: 1
  - id: revise
    role: solver
    phase: revising
    tools: []
    inputs: [draft, review]
    outputs: [draft]
    loop_to: review
"#,
    )
    .unwrap()
}

fn engine(
    def: WorkflowDefinition,
    store: ArtifactStore,
    provider: Arc<MockProvider>,
    goal: bool,
    approver: Arc<dyn CheckpointApprover>,
) -> WorkflowEngine {
    WorkflowEngine::builder(
        def,
        store,
        provider,
        EngineConfig::new("mock-model").max_steps(4),
    )
    .registry(jojo_tools::default_registry(ShellBackend::GitBash))
    .approval(ApprovalGateway::builder(Box::new(AutoApprove)).build())
    .goal_mode(goal)
    .checkpoint_approver(approver)
    .build()
}

fn ws() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    (dir, path)
}

#[tokio::test]
async fn runs_pipeline_and_archives() {
    let (_g, ws) = ws();
    let store = ArtifactStore::init(&ws, "hw1", "作业", "证明勾股定理").unwrap();
    let provider = scripted(vec![
        MockReply::Text("证明：a²+b²=c²".into()),
        MockReply::Text("检查完毕，格式完整。\nVERDICT: PASS".into()),
    ]);
    let mut eng = engine(loop_def(), store, provider, false, Arc::new(AutoConfirm));
    let outcome = eng.run().await.unwrap();
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(eng.store().phase(), Phase::Archived);
    let (_, draft) = eng.store().latest("draft").unwrap();
    assert_eq!(draft, "证明：a²+b²=c²");
    let (_, review) = eng.store().latest("review").unwrap();
    assert!(review.contains("VERDICT: PASS"));
}

#[tokio::test]
async fn review_rejection_loops_then_exits_on_cap() {
    let (_g, ws) = ws();
    let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
    // analyze 一稿 → review 打回 → revise 二稿 → review 再打回（用尽上限）→ 退出循环归档
    let provider = scripted(vec![
        MockReply::Text("草稿一".into()),
        MockReply::Text("不行\nVERDICT: REVISE: 缺引用".into()),
        MockReply::Text("草稿二".into()),
        MockReply::Text("还不行\nVERDICT: REVISE: 还缺".into()),
        MockReply::Text("草稿三".into()),
    ]);
    let mut eng = engine(loop_def(), store, provider, false, Arc::new(AutoConfirm));
    let outcome = eng.run().await.unwrap();
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(eng.store().phase(), Phase::Archived);
    // 两版 draft（初稿 + 一次修订）；正式打回 1 次（上限 1）
    assert_eq!(eng.store().versions("draft").len(), 2);
    assert_eq!(eng.store().meta().revision, 1);
    // 第三稿不应被产出（循环已退出）
    let (_, latest) = eng.store().latest("draft").unwrap();
    assert_eq!(latest, "草稿二");
}

#[tokio::test]
async fn checkpoint_pauses_and_resume_completes() {
    let (_g, ws) = ws();
    let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
    let def = WorkflowDefinition::from_yaml(
        r#"
name: cp
nodes:
  - id: analyze
    role: solver
    phase: analyzing
    inputs: [assignment]
    outputs: [draft]
    checkpoint: true
  - id: review
    role: reviewer
    phase: reviewing
    inputs: [draft]
    outputs: [review]
"#,
    )
    .unwrap();
    let provider = scripted(vec![
        MockReply::Text("草稿".into()),
        MockReply::Text("OK\nVERDICT: PASS".into()),
    ]);
    // 第一段：卡点拒绝 → 暂停
    let mut eng = engine(
        def.clone(),
        store,
        provider.clone(),
        false,
        Arc::new(AutoDecline),
    );
    let outcome = eng.run().await.unwrap();
    assert_eq!(
        outcome,
        RunOutcome::Paused {
            node: "analyze".into()
        }
    );
    assert!(eng.store().is_paused());
    assert_eq!(eng.store().meta().cursor, 1, "游标应指向下一节点");
    assert_eq!(eng.store().phase(), Phase::Analyzing);

    // 模拟进程重启：重开 store，装配新引擎，恢复暂停
    drop(eng);
    let reopened = ArtifactStore::open(&ws, "hw1").unwrap();
    assert!(reopened.is_paused());
    let mut eng2 = engine(def, reopened, provider, false, Arc::new(AutoConfirm));
    let outcome = eng2.resume().await.unwrap();
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(eng2.store().phase(), Phase::Archived);
}

#[tokio::test]
async fn goal_mode_skips_nonfinal_checkpoints() {
    let (_g, ws) = ws();
    let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
    let def = WorkflowDefinition::from_yaml(
        r#"
name: goal
nodes:
  - id: analyze
    role: solver
    phase: analyzing
    inputs: [assignment]
    outputs: [draft]
    checkpoint: true
  - id: archive
    role: archivist
    phase: awaiting_approval
    inputs: [draft]
    outputs: [report]
    checkpoint: true
"#,
    )
    .unwrap();
    let provider = scripted(vec![
        MockReply::Text("草稿".into()),
        MockReply::Text("报告".into()),
    ]);
    // goal 模式 + AutoDecline：非末卡点被跳过，末卡点（归档）仍拦住
    let mut eng = engine(def, store, provider, true, Arc::new(AutoDecline));
    let outcome = eng.run().await.unwrap();
    assert_eq!(
        outcome,
        RunOutcome::Paused {
            node: "archive".into()
        }
    );
    assert_eq!(eng.store().phase(), Phase::AwaitingApproval);
}

#[tokio::test]
async fn agent_tools_run_inside_node() {
    let (_g, ws) = ws();
    std::fs::write(ws.join("brief.txt"), "作业：简述牛顿第一定律").unwrap();
    let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
    let def = WorkflowDefinition::from_yaml(
        r#"
name: tools
nodes:
  - id: analyze
    role: analyst
    phase: analyzing
    tools: [read]
    inputs: [assignment]
    outputs: [analysis]
"#,
    )
    .unwrap();
    let provider = scripted(vec![
        MockReply::Calls {
            text: String::new(),
            calls: vec![call("c1", "read", r#"{"path":"brief.txt"}"#)],
        },
        MockReply::Text("分析：惯性定律".into()),
    ]);
    let mut eng = engine(def, store, provider, false, Arc::new(AutoConfirm));
    let outcome = eng.run().await.unwrap();
    assert_eq!(outcome, RunOutcome::Completed);
    let (_, analysis) = eng.store().latest("analysis").unwrap();
    assert_eq!(analysis, "分析：惯性定律");
}

#[tokio::test]
async fn empty_output_is_error() {
    let (_g, ws) = ws();
    let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
    let provider = scripted(vec![MockReply::Text("   ".into())]);
    let mut eng = engine(loop_def(), store, provider, false, Arc::new(AutoConfirm));
    let err = eng.run().await.unwrap_err();
    assert!(
        matches!(err, EngineError::EmptyOutput { .. }),
        "实际 {err:?}"
    );
}

#[tokio::test]
async fn unreachable_phase_is_error() {
    let (_g, ws) = ws();
    let mut store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
    // 已归档的作业无法再跑任何节点（Archived 是终态）
    store.set_phase(Phase::Archived).unwrap();
    let def = WorkflowDefinition::from_yaml(
        r#"
name: after-archive
nodes:
  - id: analyze
    role: analyst
    phase: analyzing
    inputs: [assignment]
    outputs: [m]
"#,
    )
    .unwrap();
    let provider = scripted(vec![MockReply::Text("x".into())]);
    let mut eng = engine(def, store, provider, false, Arc::new(AutoConfirm));
    let err = eng.run().await.unwrap_err();
    assert!(
        matches!(err, EngineError::NoPhasePath { .. }),
        "实际 {err:?}"
    );
    assert_eq!(eng.store().phase(), Phase::Archived);
}

#[tokio::test]
async fn skipped_phases_are_auto_advanced() {
    // 自定义两节点流水线（analyze → review）跳过中间阶段：引擎沿 BFS 路径推进
    let (_g, ws) = ws();
    let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
    let def = WorkflowDefinition::from_yaml(
        r#"
name: skip
nodes:
  - id: analyze
    role: solver
    phase: analyzing
    inputs: [assignment]
    outputs: [draft]
  - id: review
    role: reviewer
    phase: reviewing
    inputs: [draft]
    outputs: [review]
"#,
    )
    .unwrap();
    let provider = scripted(vec![
        MockReply::Text("草稿".into()),
        MockReply::Text("OK\nVERDICT: PASS".into()),
    ]);
    let mut eng = engine(def, store, provider, false, Arc::new(AutoConfirm));
    assert_eq!(eng.run().await.unwrap(), RunOutcome::Completed);
    assert_eq!(eng.store().phase(), Phase::Archived);
}

#[tokio::test]
async fn missing_input_is_marked_not_fatal() {
    let (_g, ws) = ws();
    let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
    let def = WorkflowDefinition::from_yaml(
        r#"
name: miss
nodes:
  - id: analyze
    role: analyst
    phase: analyzing
    inputs: [assignment, ghost]
    outputs: [analysis]
"#,
    )
    .unwrap();
    let provider = scripted(vec![MockReply::Text("分析".into())]);
    let mut eng = engine(def, store, provider, false, Arc::new(AutoConfirm));
    // 缺失工件只在提示词里标注，不阻断
    assert_eq!(eng.run().await.unwrap(), RunOutcome::Completed);
}

#[tokio::test]
async fn events_flow_to_bus() {
    let (_g, ws) = ws();
    let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
    let bus = EventBus::new(64);
    let mut rx = bus.subscribe();
    let provider = scripted(vec![MockReply::Text("草稿".into())]);
    let def = WorkflowDefinition::from_yaml(
        r#"
name: bus
nodes:
  - id: analyze
    role: solver
    phase: analyzing
    inputs: [assignment]
    outputs: [draft]
"#,
    )
    .unwrap();
    let mut eng =
        WorkflowEngine::builder(def, store, provider, EngineConfig::new("m").max_steps(2))
            .bus(bus.clone())
            .build();
    eng.run().await.unwrap();
    let mut tokens = String::new();
    let mut finished = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            AgentEvent::Token(t) => tokens.push_str(&t),
            AgentEvent::Finished { .. } => finished = true,
            _ => {}
        }
    }
    assert_eq!(tokens, "草稿");
    assert!(finished);
}

#[tokio::test]
async fn unconditional_self_loop_hits_guard() {
    // 自定义定义里的无条件自循环 → 节点执行次数硬上限拦下
    let (_g, ws) = ws();
    let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
    let def = WorkflowDefinition::from_yaml(
        r#"
name: selfloop
nodes:
  - id: a
    role: solver
    phase: analyzing
    inputs: [assignment]
    outputs: [draft]
    loop_to: a
"#,
    )
    .unwrap();
    let provider = scripted(vec![MockReply::Text("x".into())]);
    let mut eng = WorkflowEngine::builder(
        def,
        store,
        provider,
        EngineConfig::new("m").max_steps(2).max_node_runs(5),
    )
    .build();
    let err = eng.run().await.unwrap_err();
    assert!(
        matches!(err, EngineError::TooManyNodeRuns(5)),
        "实际 {err:?}"
    );
}

/// 等文件出现（轮询，最多 5 秒）。
async fn wait_for_file(path: &std::path::Path, timeout_ms: u64) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    while std::time::Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    false
}

#[tokio::test]
async fn kill_mid_run_then_resume_from_disk() {
    // M2-7：进程在任意点被杀 → 状态全在文件上 → 重开 store 恢复续跑。
    let (_g, ws) = ws();
    let store = ArtifactStore::init(&ws, "hw1", "作业", "x").unwrap();
    let def = WorkflowDefinition::from_yaml(
        r#"
name: kill
nodes:
  - id: analyze
    role: solver
    phase: analyzing
    inputs: [assignment]
    outputs: [draft]
  - id: review
    role: reviewer
    phase: reviewing
    inputs: [draft]
    outputs: [review]
  - id: archive
    role: archivist
    phase: awaiting_approval
    inputs: [draft, review]
    outputs: [report]
"#,
    )
    .unwrap();
    // 慢速 mock：拉宽「正在跑」窗口，让 abort 能落在节点间隙之外
    let provider = Arc::new(
        MockProvider::with_script(
            "mock",
            vec![
                MockReply::Text("分析结论".into()),
                MockReply::Text("审核通过\nVERDICT: PASS".into()),
                MockReply::Text("最终报告".into()),
            ],
        )
        .chunk_delay(std::time::Duration::from_millis(30)),
    );

    let mut eng = engine(
        def.clone(),
        store,
        provider.clone(),
        false,
        Arc::new(AutoConfirm),
    );
    let handle = tokio::spawn(async move { eng.run().await });

    // 等第一个工件落盘 → 此时引擎可能已在跑后续节点 → abort（模拟 kill -9）
    let artifacts_dir = ws.join(".jojo/assignments/hw1/artifacts");
    assert!(
        wait_for_file(&artifacts_dir.join("01-draft.md"), 5000).await,
        "第一个工件应落盘"
    );
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    handle.abort();
    let _ = handle.await;

    // ---- 从磁盘恢复：验证状态自洽 ----
    let reopened = ArtifactStore::open(&ws, "hw1").unwrap();
    let cursor = reopened.meta().cursor;
    let phase = reopened.phase();
    // 游标与阶段一致：每个已执行节点对应一次阶段推进
    let expected_phase =
        [Phase::Analyzing, Phase::Reviewing, Phase::AwaitingApproval][cursor.min(2) as usize];
    assert_eq!(
        phase, expected_phase,
        "游标 {cursor} 应对应阶段 {expected_phase:?}"
    );
    // 工件文件全部可解析、无 tmp 残留
    for a in reopened.list() {
        assert!(a.seq >= 1 && a.version >= 1);
    }
    let leftovers: Vec<_> = std::fs::read_dir(&artifacts_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "原子写不应留 tmp: {leftovers:?}");

    // ---- 恢复续跑（新引擎 = 新进程）→ 必须完成 ----
    let mut eng2 = engine(def, reopened, provider, false, Arc::new(AutoConfirm));
    let outcome = eng2.run().await.unwrap();
    assert_eq!(outcome, RunOutcome::Completed);
    assert_eq!(eng2.store().phase(), Phase::Archived);
    // 三个工件都在（draft 至少一版）
    assert!(eng2.store().latest("draft").is_some());
    assert!(eng2.store().latest("review").is_some());
    assert!(eng2.store().latest("report").is_some());
}

#[tokio::test]
async fn review_rejection_saves_review_artifact_and_revise_sees_it() {
    let (_g, ws) = ws();
    let store = ArtifactStore::init(&ws, "hw1", "作业", "任务内容").unwrap();
    let seen_requests = Arc::new(std::sync::Mutex::new(Vec::<jojo_llm::ChatRequest>::new()));
    struct RecordProvider {
        seen: Arc<std::sync::Mutex<Vec<jojo_llm::ChatRequest>>>,
        replies: std::sync::Mutex<std::collections::VecDeque<String>>,
    }
    #[async_trait]
    impl Provider for RecordProvider {
        fn name(&self) -> &str {
            "rec"
        }
        async fn complete(
            &self,
            req: &jojo_llm::ChatRequest,
        ) -> Result<jojo_llm::ChatResponse, jojo_llm::LlmError> {
            self.seen.lock().unwrap().push(req.clone());
            let text = self.replies.lock().unwrap().pop_front().unwrap_or_default();
            Ok(jojo_llm::ChatResponse {
                content: text,
                tool_calls: vec![],
                finish_reason: Some("stop".into()),
                usage: None,
            })
        }
        async fn stream(
            &self,
            req: &jojo_llm::ChatRequest,
        ) -> Result<jojo_llm::ChatStream, jojo_llm::LlmError> {
            let r = self.complete(req).await?;
            Ok(Box::pin(futures::stream::iter(vec![
                Ok(jojo_llm::StreamEvent::Delta(r.content)),
                Ok(jojo_llm::StreamEvent::Done {
                    finish_reason: Some("stop".into()),
                }),
            ])))
        }
    }

    let provider = Arc::new(RecordProvider {
        seen: seen_requests.clone(),
        replies: std::sync::Mutex::new(
            [
                "初稿内容".to_string(),
                "需要补充实验数据\nVERDICT: REVISE: 缺实验数据".to_string(),
                "修订版二稿".to_string(),
                "已补充\nVERDICT: PASS".to_string(),
            ]
            .into(),
        ),
    });
    let mut eng = WorkflowEngine::builder(
        loop_def(),
        store,
        provider,
        EngineConfig::new("m").max_steps(2),
    )
    .build();
    let outcome = eng.run().await.unwrap();
    assert_eq!(outcome, RunOutcome::Completed);

    // 1. review 工件已落盘 2 版（打回一次 + 通过一次）
    assert_eq!(eng.store().versions("review").len(), 2);
    // 2. revise 节点的 user 消息收到了第一次的评审意见，且 system 消息未重复输入材料
    let seen = seen_requests.lock().unwrap();
    assert_eq!(seen.len(), 4);
    let revise_sys = &seen[2].messages[0].content;
    let revise_user = &seen[2].messages[1].content;
    assert!(revise_user.contains("需要补充实验数据"));
    assert!(!revise_sys.contains("需要补充实验数据"));
    assert!(!revise_sys.contains("初稿内容"));
}

#[tokio::test]
async fn default_pipeline_runs_in_three_calls_with_goal_mode() {
    let (_g, ws) = ws();
    let store = ArtifactStore::init(&ws, "hw1", "作业", "证明勾股定理").unwrap();
    let def = crate::default_definition().unwrap();
    // goal 模式 + AutoDecline：跳过 plan 卡点，在 review（终检前）暂停
    let provider = scripted(vec![
        MockReply::Text("1. 列出直角三角形边长关系".into()),
        MockReply::Text("# 证明\na^2+b^2=c^2".into()),
        MockReply::Text("完整清晰\nVERDICT: PASS".into()),
    ]);
    let mut eng = engine(
        def.clone(),
        store,
        provider.clone(),
        true,
        Arc::new(AutoDecline),
    );
    let outcome = eng.run().await.unwrap();
    assert_eq!(
        outcome,
        RunOutcome::Paused {
            node: "review".into()
        }
    );

    // 确认归档后直接完成
    let reopened = ArtifactStore::open(&ws, "hw1").unwrap();
    let mut eng2 = engine(def, reopened, provider, true, Arc::new(AutoConfirm));
    assert_eq!(eng2.resume().await.unwrap(), RunOutcome::Completed);
    assert_eq!(eng2.store().phase(), Phase::Archived);
    assert!(eng2.store().latest("plan").is_some());
    assert!(eng2.store().latest("report").is_some());
    assert!(eng2.store().latest("review").is_some());
}

#[tokio::test]
async fn interrupting_first_fast_node_preserves_the_workflow_before_any_artifact() {
    let (_guard, workspace) = ws();
    let store = ArtifactStore::init(&workspace, "hw", "练习", "题目").unwrap();
    let provider = Arc::new(
        MockProvider::with_replies("mock", vec!["报告".into()])
            .chunk_delay(std::time::Duration::from_secs(30)),
    );
    let mut original = engine(
        crate::fast_definition().unwrap(),
        store,
        provider,
        false,
        Arc::new(AutoConfirm),
    );
    let (started, mut wait) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        original
            .resume_observed(|_, _| {
                let _ = started.send(());
            })
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), wait.recv())
        .await
        .unwrap()
        .unwrap();
    task.abort();
    let _ = task.await;
    let open = || ArtifactStore::open(&workspace, "hw").unwrap();
    assert_eq!(open().meta().workflow.as_deref(), Some("fast-assignment"));
    assert!(open().list().is_empty());
    let mut wrong = engine(
        crate::default_definition().unwrap(),
        open(),
        scripted(vec![]),
        false,
        Arc::new(AutoConfirm),
    );
    assert!(matches!(
        wrong.run().await,
        Err(EngineError::Artifact(
            jojo_kernel::ArtifactError::WorkflowMismatch { .. }
        ))
    ));
    let mut resumed = engine(
        crate::fast_definition().unwrap(),
        open(),
        scripted(vec!["报告".into()]),
        false,
        Arc::new(AutoConfirm),
    );
    assert_eq!(resumed.run().await.unwrap(), RunOutcome::Completed);
    assert_eq!(open().list().len(), 1);
}

#[tokio::test]
async fn fast_pipeline_completes_in_one_call() {
    let (_g, ws) = ws();
    let store = ArtifactStore::init(&ws, "hw1", "作业", "快速解题").unwrap();
    let def = crate::fast_definition().unwrap();
    let provider = scripted(vec![MockReply::Text("# 最终报告\n答案是42".into())]);
    let mut eng = engine(def, store, provider, true, Arc::new(AutoConfirm));
    assert_eq!(eng.run().await.unwrap(), RunOutcome::Completed);
    let (_, report) = eng.store().latest("report").unwrap();
    assert_eq!(report, "# 最终报告\n答案是42");
}

#[tokio::test]
async fn vault_expands_profile_in_artifact_blocks_secret_and_redacts_for_reviewer() {
    use jojo_kernel::VaultEntry;
    use std::sync::Mutex;

    let (_g, ws) = ws();
    let store = ArtifactStore::init(&ws, "hw-vault", "实验报告", "写报告封面").unwrap();
    let def = crate::default_definition().unwrap();

    let vault = Arc::new(
        Vault::in_memory([
            VaultEntry::profile("student.name", "张小明").with_description("姓名"),
            VaultEntry::profile("student.id", "2024001234").with_description("学号"),
            VaultEntry::secret("site.oj.password", "NeverWriteToArtifact!99"),
        ])
        .unwrap(),
    );

    let seen_requests = Arc::new(Mutex::new(Vec::<jojo_llm::ChatRequest>::new()));
    struct CapturingProvider {
        seen: Arc<Mutex<Vec<jojo_llm::ChatRequest>>>,
        replies: Mutex<std::collections::VecDeque<String>>,
    }
    #[async_trait]
    impl Provider for CapturingProvider {
        fn name(&self) -> &str {
            "cap"
        }
        async fn complete(
            &self,
            req: &jojo_llm::ChatRequest,
        ) -> Result<jojo_llm::ChatResponse, jojo_llm::LlmError> {
            self.seen.lock().unwrap().push(req.clone());
            let text = self.replies.lock().unwrap().pop_front().unwrap_or_default();
            Ok(jojo_llm::ChatResponse {
                content: text,
                tool_calls: vec![],
                finish_reason: Some("stop".into()),
                usage: None,
            })
        }
        async fn stream(
            &self,
            req: &jojo_llm::ChatRequest,
        ) -> Result<jojo_llm::ChatStream, jojo_llm::LlmError> {
            let r = self.complete(req).await?;
            Ok(Box::pin(futures::stream::iter(vec![
                Ok(jojo_llm::StreamEvent::Delta(r.content)),
                Ok(jojo_llm::StreamEvent::Done {
                    finish_reason: r.finish_reason,
                }),
            ])))
        }
    }

    let provider = Arc::new(CapturingProvider {
        seen: seen_requests.clone(),
        replies: Mutex::new(
            [
                "1. 填写封面并完成实验".to_string(),
                "# 实验报告\n姓名：{{vault:student.name}}\n学号：{{vault:student.id}}\n误写密码：{{vault:site.oj.password}}".to_string(),
                "格式完整\nVERDICT: PASS".to_string(),
            ]
            .into(),
        ),
    });

    let mut eng = WorkflowEngine::builder(def, store, provider, EngineConfig::new("m"))
        .registry(jojo_tools::default_registry_with_vault(
            jojo_tools::ShellBackend::GitBash,
            vault.clone(),
        ))
        .vault(vault)
        .goal_mode(true)
        .checkpoint_approver(Arc::new(AutoConfirm))
        .build();

    assert_eq!(eng.run().await.unwrap(), RunOutcome::Completed);

    // 1. 落盘的 report 工件自动展开了 profile，但绝不展开 secret
    let (_, report) = eng.store().latest("report").unwrap();
    assert!(report.contains("姓名：张小明"));
    assert!(report.contains("学号：2024001234"));
    assert!(report.contains("{{vault:site.oj.password}}"));
    assert!(!report.contains("NeverWriteToArtifact!99"));

    // 2. review 节点收到的输入已反向脱敏（LLM 全程不见真名/学号），且系统提示含豁免说明
    let seen = seen_requests.lock().unwrap();
    assert_eq!(seen.len(), 3);
    let review_sys = &seen[2].messages[0].content;
    let review_user = &seen[2].messages[1].content;
    assert!(review_sys.contains("不属于未完成占位符"));
    assert!(review_user.contains("{{vault:student.name}}"));
    assert!(review_user.contains("{{vault:student.id}}"));
    assert!(!review_user.contains("张小明"));
    assert!(!review_user.contains("2024001234"));
}
