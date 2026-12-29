use super::*;
use jojo_app::ArtifactStore;
use jojo_llm::MockProvider;
use tokio::sync::oneshot;

#[test]
fn drafts_need_an_id_and_nonblank_source() {
    for (id, source, valid) in [
        ("", "a", false),
        ("hw", " \n", false),
        (" hw ", "# 标题", true),
    ] {
        let draft = Draft {
            id: id.into(),
            title: "".into(),
            source: source.into(),
        };
        let cmd = draft.command(true);
        assert_eq!(cmd.is_some(), valid);
        if let Some(cmd) = cmd {
            assert_eq!(cmd.id(), "hw");
            assert!(matches!(cmd, WorkCommand::Run { goal: true, .. }));
        }
    }
}

#[test]
fn diff_keeps_checkpoint_live_and_only_one_decision_wins() {
    for accept in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let host = Host::offline(dir.path(), MockProvider::new("mock"));
        let mut store = ArtifactStore::init(dir.path(), "hw", "实验", "x").unwrap();
        for body in ["旧版", "新版"] {
            store.save_artifact("report", "md", body).unwrap();
        }
        let review = store.save_artifact("review", "md", "ok").unwrap();
        store.finish_node("review", 4, Some(review)).unwrap();
        let snapshot = host.workflow_snapshot("hw").unwrap();
        let mut state = Workflow::default();
        state.load(&host, &snapshot);
        assert_eq!(state.doc.file.as_ref().unwrap().name, "review");
        let (reply, mut rx) = oneshot::channel();
        state.checkpoint = Some(Checkpoint {
            node: "review".into(),
            output: "review".into(),
            summary: "summary".into(),
            reply,
        });
        state.doc.open_comparison(&host, &snapshot, "review");
        let file = state.doc.file.as_ref().unwrap();
        assert_eq!((&*file.name, file.version), ("report", 2));
        assert!(rx.try_recv().is_err());
        assert!(state.decide(accept));
        assert!(!state.decide(!accept));
        assert_eq!(rx.try_recv(), Ok(accept));
    }
}
