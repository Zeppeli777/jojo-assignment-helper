//! 使用真实 Tower Service 与临时工作区。工具测试只在临时目录内写文本。
use std::{fs, time::Duration};

use http::{Request, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use jojo_app::{ArtifactStore, Host};
use jojo_kernel::AuditEntry;
use jojo_llm::{MockProvider, MockReply, ToolCall};
use jojo_server::{Router, router};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};
use tower::ServiceExt;

struct Fixture {
    dir: tempfile::TempDir,
    app: Router,
}

impl Fixture {
    fn new(replies: Vec<MockReply>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let app = router(Host::offline(
            dir.path(),
            MockProvider::with_script("mock", replies),
        ));
        Self { dir, app }
    }

    async fn json(&self, path: &str, body: Option<Value>, expected: u16) -> Value {
        let req = Request::builder()
            .method(if body.is_some() { "POST" } else { "GET" })
            .uri(path)
            .header(header::HOST, "127.0.0.1:8787")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::<Bytes>::from(
                body.map(|v| v.to_string()).unwrap_or_default(),
            ))
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            status,
            expected,
            "{path} {}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn get(&self, path: &str) -> Value {
        self.json(path, None, 200).await
    }

    async fn run(&self, id: &str, goal: bool) {
        self.json(
            "/api/workflows",
            Some(json!({"id":id,"source":"# 中文作业\n\n要求","goal":goal})),
            202,
        )
        .await;
    }

    async fn pending(&self, id: &str) -> Value {
        timeout(Duration::from_secs(6), async {
            loop {
                let list = self.get("/api/approvals").await;
                if let Some(ticket) = list
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|t| t["workflow_id"] == id)
                {
                    return ticket.clone();
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("没有收到审批")
    }

    async fn settle(&self, id: &str) -> Value {
        timeout(Duration::from_secs(6), async {
            loop {
                let detail = self.get(&format!("/api/workflows/{id}")).await;
                if detail["running"] == false {
                    return detail;
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("任务没有结束")
    }

    async fn decide(&self, ticket: &Value, body: Value, status: u16) {
        self.json(
            &format!("/api/approvals/{}/resolve", ticket["id"].as_str().unwrap()),
            Some(body),
            status,
        )
        .await;
    }

    fn store(&self, id: &str) -> ArtifactStore {
        ArtifactStore::open(self.dir.path(), id).unwrap()
    }

    fn audit(&self, id: &str) -> Vec<AuditEntry> {
        fs::read_to_string(self.store(id).audit_path())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

#[tokio::test]
async fn create_reject_resume_approve_preserves_checkpoint_and_audit() {
    let f = Fixture::new(vec!["# 规划".into(), "报告".into(), "VERDICT: PASS".into()]);
    assert_eq!(f.get("/api/workflows").await, json!([]));
    f.run("lab", false).await;
    let plan = f.pending("lab").await;
    assert_eq!(plan["node"], "plan");
    assert!(plan["summary"].as_str().unwrap().contains("规划"));
    let list = f.get("/api/workflows").await;
    assert_eq!(list[0]["title"], "中文作业");
    assert_eq!(list[0]["phase"], "planning");
    assert_eq!(list[0]["running"], true);
    let detail = f.get("/api/workflows/lab").await;
    assert_eq!(detail["nodes"][0]["status"], "awaiting_approval");
    assert_eq!(detail["meta"]["checkpoint"]["node"], "plan");
    assert_eq!(f.get("/api/approvals/pending").await[0], plan);
    f.decide(&plan, json!({"action":"edit","args":{"a":1}}), 422)
        .await;
    f.decide(&plan, json!({"action":"approve","args":{"a":1}}), 400)
        .await;
    f.decide(&plan, json!({"action":"reject"}), 200).await;
    assert_eq!(f.settle("lab").await["meta"]["paused"], true);
    assert_eq!(f.get("/api/approvals").await, json!([]));
    f.json("/api/workflows/lab/resume", Some(json!({})), 202)
        .await;
    let retried = f.pending("lab").await;
    assert_ne!(plan["id"], retried["id"]);
    assert_eq!(f.store("lab").versions("plan").len(), 1);
    f.decide(&plan, json!({"action":"approve"}), 409).await;
    f.decide(&retried, json!({"action":"approve"}), 200).await;
    let review = f.pending("lab").await;
    assert_eq!(review["node"], "review");
    f.decide(&review, json!({"action":"approve"}), 200).await;
    let detail = f.settle("lab").await;
    assert_eq!(detail["meta"]["phase"], "archived");
    assert_eq!(detail["nodes"][3]["status"], "skipped");
    f.json("/api/workflows/lab/resume", Some(json!({})), 409)
        .await;
    let audit = f.audit("lab");
    assert_eq!(audit.len(), 3);
    assert!(audit.iter().all(|a| a.tool == "checkpoint"));
    assert!(
        !audit[0].decision.is_approved()
            && audit[1].decision.is_approved()
            && audit[2].decision.is_approved()
    );
}

#[tokio::test]
async fn editing_and_rejecting_tools_uses_gateway_and_never_allow_list() {
    let calls = ["original.md", "reject.md", "shutdown-blocked.md", "safe.md"]
        .into_iter()
        .enumerate()
        .map(|(i, path)| ToolCall {
            id: format!("w{i}"),
            name: "write".into(),
            arguments: json!({"path":path,"content":"未编辑"}).to_string(),
        })
        .collect();
    let f = Fixture::new(vec![
        "计划".into(),
        MockReply::Calls {
            text: String::new(),
            calls,
        },
        "完成".into(),
        "VERDICT: PASS".into(),
    ]);
    f.run("hw", true).await;
    let write = f.pending("hw").await;
    assert_eq!(write["kind"], "tool");
    assert_eq!(write["request"]["target"], "original.md");
    f.decide(&write, json!({"action":"edit","args":[]}), 400)
        .await;
    f.decide(&write, json!({"action":"edit","args":{}}), 422)
        .await;
    f.decide(
        &write,
        json!({"action":"edit","args":{"path":"edited.md","content":"编辑后"}}),
        200,
    )
    .await;
    let reject = f.pending("hw").await;
    f.decide(&reject, json!({"action":"reject"}), 200).await;
    let last = f.pending("hw").await;
    assert_eq!(last["request"]["target"], "safe.md");
    f.decide(
        &last,
        json!({"action":"edit","args":{"path":"shutdown-edit.md","content":"不得执行"}}),
        200,
    )
    .await;
    let review = f.pending("hw").await;
    assert_eq!(review["node"], "review");
    f.decide(&review, json!({"action":"approve"}), 200).await;
    assert_eq!(f.settle("hw").await["meta"]["phase"], "archived");
    assert_eq!(
        fs::read_to_string(f.dir.path().join("edited.md")).unwrap(),
        "编辑后"
    );
    for file in [
        "original.md",
        "reject.md",
        "safe.md",
        "shutdown-blocked.md",
        "shutdown-edit.md",
    ] {
        assert!(!f.dir.path().join(file).exists(), "{file}");
    }
    let audit = f.audit("hw");
    assert!(matches!(audit[0].decision, jojo_app::Decision::Edit(_)));
    assert_eq!(
        audit
            .iter()
            .filter(|a| a.source == "never_list" && !a.decision.is_approved())
            .count(),
        2
    );
    assert_eq!(audit[1].decision, jojo_app::Decision::Deny);
}

#[tokio::test]
async fn concurrent_starts_and_decisions_have_exactly_one_winner() {
    let f = Fixture::new(vec!["回复".into()]);
    let submit = || async {
        let req = Request::post("/api/workflows")
            .header("host", "localhost")
            .header("content-type", "application/json")
            .body(Full::<Bytes>::from(r#"{"id":"a","source":"题目"}"#))
            .unwrap();
        f.app.clone().oneshot(req).await.unwrap().status().as_u16()
    };
    let (a, b) = tokio::join!(submit(), submit());
    assert!(matches!((a, b), (202, 409) | (409, 202)));
    f.run("b", false).await;
    let first = f.pending("a").await;
    let other = f.pending("b").await;
    assert_eq!(f.get("/api/approvals").await.as_array().unwrap().len(), 2);
    f.json("/api/workflows/a/resume", Some(json!({})), 409)
        .await;
    let resolve = || async {
        let url = format!("/api/approvals/{}/resolve", first["id"].as_str().unwrap());
        let req = Request::post(url)
            .header("host", "localhost")
            .header("content-type", "application/json")
            .body(Full::<Bytes>::from(r#"{"action":"reject"}"#))
            .unwrap();
        f.app.clone().oneshot(req).await.unwrap().status().as_u16()
    };
    let (a, b) = tokio::join!(resolve(), resolve());
    assert!(matches!((a, b), (200, 409) | (409, 200)));
    assert_eq!(f.settle("a").await["meta"]["paused"], true);
    assert_eq!(f.get("/api/approvals").await, json!([other.clone()]));
    f.decide(&other, json!({"action":"reject"}), 200).await;
    f.settle("b").await;
    assert_eq!(f.audit("a").len(), 1);
    assert_eq!(f.audit("b").len(), 1);
}

#[tokio::test]
async fn stale_checkpoint_does_not_archive_after_report_changed() {
    let f = Fixture::new(vec!["规划".into(), "未改".into(), "VERDICT: PASS".into()]);
    f.run("a", true).await;
    let ticket = f.pending("a").await;
    f.store("a")
        .save_artifact("report", "md", "其他窗口修改")
        .unwrap();
    f.decide(&ticket, json!({"action":"approve"}), 200).await;
    let detail = f.settle("a").await;
    assert_eq!(detail["meta"]["checkpoint"]["node"], "review");
    assert_eq!(detail["meta"]["paused"], true);
    assert_eq!(f.audit("a")[0].source, "checkpoint_stale");
    assert!(f.get("/api/approvals").await.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn service_restart_discards_receipts_but_recovers_disk_checkpoint() {
    let f = Fixture::new(vec!["原规划".into()]);
    f.run("a", false).await;
    let prev = f.pending("a").await;
    drop(f.app);
    let app = router(Host::offline(f.dir.path(), MockProvider::new("mock")));
    let resumed = Fixture { app, dir: f.dir };
    resumed
        .json("/api/workflows/a/resume", Some(json!({"goal":true})), 202)
        .await;
    let next = resumed.pending("a").await;
    assert_eq!(next["node"], "plan");
    assert_eq!(prev["summary"], next["summary"]);
    assert_ne!(prev["id"], next["id"]);
    resumed
        .decide(&prev, json!({"action":"approve"}), 409)
        .await;
    resumed.decide(&next, json!({"action":"reject"}), 200).await;
    resumed.settle("a").await;
}

#[tokio::test]
async fn reads_exact_versions_diffs_and_docx_without_changing_artifacts() {
    let f = Fixture::new(vec![]);
    let mut store = ArtifactStore::init(f.dir.path(), "lab", "标题", "内容").unwrap();
    for text in ["共用\r\n删掉\n", "中间版", "共用\n加上\n"] {
        store.save_artifact("report", "md", text).unwrap();
    }
    store
        .save_artifact("card-01", "md", "# 概念卡：采样")
        .unwrap();
    store.save_artifact("data", "json", "[]").unwrap();
    let list = f.get("/api/workflows/lab/artifacts").await;
    assert_eq!(list.as_array().unwrap().len(), 5);
    assert_eq!(list[2]["file_name"], "01-report.v3.md");
    let diff = f
        .get("/api/workflows/lab/artifacts/report/diff?from=1&to=3")
        .await;
    assert_eq!(diff["removed"], 1);
    assert_eq!(diff["added"], 1);
    assert_eq!(diff["lines"][0]["text"], "共用\n");
    assert_eq!(diff["lines"][1]["kind"], "delete");
    assert_eq!(diff["lines"][1]["old_line"], 2);
    assert_eq!(diff["lines"][2]["new_line"], 2);
    for (path, expected) in [
        ("artifacts/01-report.v2.md", "中间版"),
        ("artifacts/report", "共用\n加上\n"),
        ("artifacts/card-01/docx", "采样"),
        ("report.docx", "加上"),
    ] {
        let req = Request::get(format!("/api/workflows/lab/{path}"))
            .header("host", "[::1]:9999")
            .body(Full::<Bytes>::default())
            .unwrap();
        let res = f.app.clone().oneshot(req).await.unwrap();
        let word = path.ends_with("docx");
        assert_eq!(res.status(), 200);
        if word {
            assert!(
                res.headers()[header::CONTENT_DISPOSITION]
                    .to_str()
                    .unwrap()
                    .contains("filename*=UTF-8''")
            );
            assert!(
                res.headers()[header::CONTENT_TYPE]
                    .to_str()
                    .unwrap()
                    .contains("wordprocessingml")
            );
        }
        let data = res.into_body().collect().await.unwrap().to_bytes();
        if word {
            let zip = async_zip::base::read::mem::ZipFileReader::new(data.to_vec())
                .await
                .unwrap();
            let index = zip
                .file()
                .entries()
                .iter()
                .position(|e| e.filename().as_str().unwrap() == "word/document.xml")
                .unwrap();
            let mut xml = String::new();
            zip.reader_with_entry(index)
                .await
                .unwrap()
                .read_to_string_checked(&mut xml)
                .await
                .unwrap();
            assert!(xml.contains(expected));
        } else {
            assert_eq!(&data[..], expected.as_bytes());
        }
    }
    assert!(!store.root().join("exports").exists());
    assert_eq!(list, f.get("/api/workflows/lab/artifacts").await);
}

#[tokio::test]
async fn malformed_requests_are_safe_and_do_not_expose_paths_or_raw_errors() {
    let f = Fixture::new(vec![]);
    let mut store = ArtifactStore::init(f.dir.path(), "a", "t", "s").unwrap();
    store.save_artifact("data", "json", "[]").unwrap();
    for (path, code) in [
        ("/api/workflows/missing", 404),
        ("/api/workflows/%2e%2e", 400),
        ("/api/workflows/x%2fy", 400),
        ("/api/workflows/a/artifacts/..%5Cassignment.json", 400),
        ("/api/workflows/a/artifacts/%FF", 400),
        ("/api/workflows/a/artifacts/%ZZ", 400),
        ("/api/workflows/a/artifacts/nope", 404),
        ("/api/workflows/a/artifacts/data/docx", 422),
        ("/api/workflows/a/artifacts/data/diff?from=1&to=1", 400),
        ("/api/workflows/a/artifacts/data/diff?from=1&to=2", 404),
        ("/api/workflows/a/artifacts/data/diff?from=x", 400),
        ("/api/workflows/a/resume", 405),
        ("/ws/events", 400),
        ("/nope", 404),
    ] {
        let error = f.json(path, None, code).await;
        assert!(!error.to_string().contains(&*f.dir.path().to_string_lossy()));
    }
    for bad in [
        json!({"id":"../b","source":"x"}),
        json!({"id":"b","source":""}),
        json!({"id":"b","source":"x","auto_approve":true}),
    ] {
        f.json("/api/workflows", Some(bad), 400).await;
    }
    for (data, mime, status) in [
        ("not-json".into(), "application/json", 400),
        ("{}".into(), "text/plain", 415),
        ("x".repeat(270000), "application/json", 413),
    ] {
        let req = Request::post("/api/workflows")
            .header("host", "localhost")
            .header("content-type", mime)
            .body(Full::<Bytes>::from(data))
            .unwrap();
        assert_eq!(f.app.clone().oneshot(req).await.unwrap().status(), status);
    }
    fs::write(store.assignment_path(), "private-fixture-error").unwrap();
    let result = f.json("/api/workflows/a", None, 422).await;
    assert!(!result.to_string().contains("private-fixture-error"));
    assert_eq!(f.get("/api/workflows").await.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn loopback_and_same_origin_are_required_even_for_websocket() {
    assert!(
        jojo_server::bind("0.0.0.0:0".parse().unwrap())
            .await
            .is_err()
    );
    assert!(jojo_server::bind("[::]:0".parse().unwrap()).await.is_err());
    let f = Fixture::new(vec![]);
    for (host, origin, path, status) in [
        (
            "127.0.0.1:8787",
            "http://127.0.0.1:8787",
            "/api/workflows",
            200,
        ),
        (
            "127.0.0.1:8787",
            "http://127.0.0.1:9999",
            "/api/workflows",
            403,
        ),
        (
            "untrusted.example",
            "http://untrusted.example",
            "/api/workflows",
            403,
        ),
        ("localhost", "null", "/api/workflows", 403),
        ("localhost", "http://untrusted.example", "/ws/events", 403),
    ] {
        let req = Request::get(path)
            .header("host", host)
            .header("origin", origin)
            .body(Full::<Bytes>::default())
            .unwrap();
        assert_eq!(f.app.clone().oneshot(req).await.unwrap().status(), status);
    }
    assert_eq!(f.app.subscribers(), 0);
}
