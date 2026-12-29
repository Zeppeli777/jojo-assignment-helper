//! 真实 CLI 进程，只在临时作业目录中使用 MockProvider。
use std::{fs, path::Path, process::Command};

use jojo_kernel::{ArtifactStore, Phase};

fn invoke(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_jojo"))
        .current_dir(dir)
        .env("JOJO_CONFIG", dir.join("jojo.toml"))
        .env("JOJO_PROVIDER", "mock")
        .env("JOJO_AUTO_APPROVE", "false")
        .env_remove("JOJO_WORKFLOW")
        .env_remove("JOJO_API_KEY")
        .env("USERPROFILE", dir)
        .env("HOME", dir)
        .args(args)
        .output()
        .unwrap()
}

fn cli(dir: &Path, args: &[&str]) -> String {
    let output = invoke(dir, args);
    assert!(output.status.success(), "{args:?} {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn resume_rechecks_final_gate_without_repeating_the_node() {
    for (flag, terminal) in [("--fast", "solve"), ("--goal", "review")] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("jojo.toml"), "provider = \"mock\"").unwrap();
        fs::write(dir.join("hw.md"), "# 实验\n计算信号频率").unwrap();
        let open = || ArtifactStore::open(dir, "hw").unwrap();
        // output() 让 stdin 立即 EOF，按默认拒绝处理。
        cli(dir, &["run", "hw.md", flag]);
        let paused = open();
        assert!(paused.is_paused());
        assert_eq!(paused.meta().checkpoint.as_ref().unwrap().node, terminal);
        let artifacts = paused.list();
        cli(dir, &["resume", "hw"]);
        assert!(open().is_paused());
        cli(dir, &["resume", "hw", "--yes"]);
        assert_eq!(open().phase(), Phase::Archived);
        assert_eq!(open().list(), artifacts);
        assert!(open().meta().checkpoint.is_none());
        assert!(cli(dir, &["artifacts", "ls", "hw"]).contains("report"));
        assert_eq!(
            cli(dir, &["artifacts", "show", "hw", "report"]).trim(),
            open().latest("report").unwrap().1.trim()
        );
    }
}

#[test]
fn custom_workflow_resumes_from_its_own_checkpoint() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("hw.md"), "# 实验\n测量信号频率").unwrap();
    fs::write(
        dir.join("class.yml"),
        "name: classroom
nodes:
  - id: answer
    role: solver
    phase: generating
    inputs: [assignment]
    outputs: [report]
    checkpoint: true
",
    )
    .unwrap();
    cli(dir, &["run", "hw.md", "--workflow", "class.yml"]);
    let open = || ArtifactStore::open(dir, "hw").unwrap();
    let paused = open();
    assert_eq!(paused.meta().workflow.as_deref(), Some("classroom"));
    assert_eq!(paused.meta().checkpoint.as_ref().unwrap().node, "answer");
    let original = fs::read_to_string(dir.join("class.yml")).unwrap();
    let state = fs::read(paused.assignment_path()).unwrap();
    for changed in [
        original.replace("id: answer", "id: replacement"),
        format!("{original}  - id: extra\n    role: reviewer\n    phase: reviewing\n"),
    ] {
        fs::write(dir.join("changed.yml"), changed).unwrap();
        let result = invoke(dir, &["resume", "hw", "--workflow", "changed.yml", "--yes"]);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("节点顺序已变化"));
        assert_eq!(fs::read(paused.assignment_path()).unwrap(), state);
    }
    cli(dir, &["resume", "hw", "--workflow", "class.yml", "--yes"]);
    assert_eq!(open().phase(), Phase::Archived);
    assert_eq!(open().list(), paused.list());
    assert_eq!(open().list().len(), 1);
}

#[test]
fn replay_shares_the_desktop_step_count_and_never_advances_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut store = ArtifactStore::init(dir, "hw", "示波器", "实验").unwrap();
    assert!(cli(dir, &["teach", "replay", "hw"]).contains("暂无教学步骤"));
    store
        .save_artifact("plan", "md", "1. 不同的旧计划")
        .unwrap();
    store
        .save_artifact(
            "teach-steps",
            "json",
            r#"[{"title":"接线","detail":""},{"title":"读数","detail":""}]"#,
        )
        .unwrap();
    for (done, expected) in [
        ("[0]", "已完成 1/2 步，从第 2 步继续"),
        ("[0,1]", "全部步骤已完成。共 2 步"),
    ] {
        let progress = format!(r#"{{"completed":{done}}}"#);
        store
            .upsert_artifact("teach-progress", "json", &progress)
            .unwrap();
        let before = store.list();
        assert!(cli(dir, &["teach", "replay", "hw"]).contains(expected));
        assert_eq!(store.list(), before);
        assert_eq!(store.latest("teach-progress").unwrap().1, progress);
    }
}

#[test]
fn mastery_cli_exit_leaves_a_readable_desktop_report() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut store = ArtifactStore::init(dir, "hw", "示波器", "实验").unwrap();
    store
        .save_artifact("concepts", "json", r#"[{"name":"采样率","note":"频次"}]"#)
        .unwrap();
    let output = cli(dir, &["mastery", "start", "hw"]);
    assert!(output.contains("采样率"));
    let host = jojo_app::Host::offline(dir, jojo_llm::MockProvider::new("mock"));
    let result = host.mastery_snapshot("hw").unwrap();
    assert_eq!(
        result.results[0].outcome,
        jojo_app::ConceptOutcome::Abandoned
    );
    assert!(result.report.unwrap().contains("中途退出"));
    assert!(result.cards[0].is_some());
}

#[test]
fn legacy_pauses_still_require_approval_without_regeneration() {
    for (phase, cursor, name, node) in [
        (Phase::Planning, 1, "plan", "plan"),
        (Phase::Generating, 1, "report", "solve"),
        (Phase::Reviewing, 4, "review", "review"),
        (Phase::Reviewing, 3, "review", "review"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut old = ArtifactStore::init(dir, "hw", "历史作业", "原始要求").unwrap();
        old.set_phase(phase).unwrap();
        old.set_cursor(cursor).unwrap();
        old.save_artifact(name, "md", "上次尚未确认的内容").unwrap();
        old.set_paused(true).unwrap();
        let previous = old.list();

        let output = cli(dir, &["resume", "hw", "--goal"]);
        let current = ArtifactStore::open(dir, "hw").unwrap();
        assert!(
            output.contains("上次尚未确认的内容"),
            "{name}/{cursor}: {output}"
        );
        assert!(current.is_paused());
        assert_eq!(current.meta().checkpoint.as_ref().unwrap().node, node);
        assert_eq!(current.meta().cursor, cursor);
        assert_eq!(current.list(), previous);
        assert_eq!(current.phase(), phase);
    }
}
