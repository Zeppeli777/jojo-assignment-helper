//! 端到端：ReActAgent + 真实内置工具（MockProvider 脚本化工具调用）。
//!
//! kernel 测试用桩工具验证编排逻辑；这里验证真实工具（read/shell/write）
//! 在 agent 循环里跑通，且审批网关对真实工具有效。

use jojo_kernel::approval::{ApprovalGateway, AutoApprove, AutoDeny};
use jojo_kernel::react::{ReActAgent, ReActConfig};
use jojo_kernel::tool::Ctx;
use jojo_llm::{MockProvider, MockReply, ToolCall};
use jojo_tools::{ShellBackend, default_registry};
use std::sync::Arc;

fn call(id: &str, name: &str, args: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments: args.into(),
    }
}

#[tokio::test]
async fn agent_reads_real_file() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.txt"), "作业要求：证明勾股定理").unwrap();

    let provider = Arc::new(MockProvider::with_script(
        "mock",
        vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![call("c1", "read", r#"{"path":"note.txt"}"#)],
            },
            MockReply::Text("已读到作业要求".into()),
        ],
    ));
    let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
        .tools(default_registry(ShellBackend::GitBash))
        .approval(ApprovalGateway::builder(Box::new(AutoApprove)).build())
        .ctx(Ctx::new(dir.path()))
        .build();

    let out = agent.run("读一下 note.txt").await.unwrap();
    assert_eq!(out, "已读到作业要求");
}

#[tokio::test]
async fn agent_runs_real_shell() {
    if std::process::Command::new(jojo_tools::resolve_git_bash())
        .arg("-c")
        .arg("exit 0")
        .status()
        .is_err()
    {
        eprintln!("跳过：环境无 bash");
        return;
    }
    let dir = tempfile::tempdir().unwrap();

    let provider = Arc::new(MockProvider::with_script(
        "mock",
        vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![call(
                    "c1",
                    "shell",
                    r#"{"command":"echo hello-from-shell"}"#,
                )],
            },
            MockReply::Text("跑完了".into()),
        ],
    ));
    let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
        .tools(default_registry(ShellBackend::GitBash))
        .approval(ApprovalGateway::builder(Box::new(AutoApprove)).build())
        .ctx(Ctx::new(dir.path()))
        .build();

    let out = agent.run("跑个命令").await.unwrap();
    assert_eq!(out, "跑完了");
}

#[tokio::test]
async fn agent_write_is_blocked_by_deny() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("out.md");

    let provider = Arc::new(MockProvider::with_script(
        "mock",
        vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![call("c1", "write", r#"{"path":"out.md","content":"x"}"#)],
            },
            MockReply::Text("没写成".into()),
        ],
    ));
    let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
        .tools(default_registry(ShellBackend::GitBash))
        .approval(ApprovalGateway::builder(Box::new(AutoDeny)).build())
        .ctx(Ctx::new(dir.path()))
        .build();

    let out = agent.run("写个文件").await.unwrap();
    assert_eq!(out, "没写成");
    assert!(!target.exists(), "审批拒绝后文件不应被创建");
}

#[tokio::test]
async fn agent_write_succeeds_after_approve() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("out.md");

    let provider = Arc::new(MockProvider::with_script(
        "mock",
        vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![call("c1", "write", r#"{"path":"out.md","content":"内容"}"#)],
            },
            MockReply::Text("写好了".into()),
        ],
    ));
    let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
        .tools(default_registry(ShellBackend::GitBash))
        .approval(ApprovalGateway::builder(Box::new(AutoApprove)).build())
        .ctx(Ctx::new(dir.path()))
        .build();

    let out = agent.run("写个文件").await.unwrap();
    assert_eq!(out, "写好了");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "内容");
}

/// 全表工具集齐 + schema 可序列化（LLM tools 参数可构造）。
#[tokio::test]
async fn default_registry_exposes_all_tools() {
    let registry = default_registry(ShellBackend::GitBash);
    assert_eq!(registry.len(), 8);
    for name in [
        "read",
        "write",
        "patch",
        "shell",
        "search",
        "web_fetch",
        "web_search",
        "vault_list",
    ] {
        assert!(registry.contains(name), "缺少工具 {name}");
    }
    // schema 能转成 LLM wire 定义
    let defs: Vec<jojo_llm::ToolDefinition> =
        registry.schemas().iter().map(|s| s.to_llm()).collect();
    assert_eq!(defs.len(), 8);
    assert!(defs.iter().all(|d| d.parameters.is_object()));
}

/// 端到端闭环：vault_list → write（展开 profile）→ read（脱敏回读）→ patch（展开精准替换）。
#[tokio::test]
async fn agent_vault_write_read_patch_roundtrip_stays_zero_plaintext_for_llm() {
    use jojo_kernel::react::{AgentEvent, EventBus};
    use jojo_kernel::{Vault, VaultEntry};

    let dir = tempfile::tempdir().unwrap();
    let vault = Arc::new(
        Vault::in_memory([
            VaultEntry::profile("student.name", "张小明").with_description("姓名"),
            VaultEntry::profile("student.id", "2024001234").with_description("学号"),
            VaultEntry::secret("site.oj.password", "SuperSecret#99"),
        ])
        .unwrap(),
    );

    let provider = Arc::new(MockProvider::with_script(
        "mock",
        vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![call("c1", "vault_list", r#"{}"#)],
            },
            MockReply::Calls {
                text: String::new(),
                calls: vec![call(
                    "c2",
                    "write",
                    r#"{"path":"{{vault:student.id}}_cover.md","content":"姓名：{{vault:student.name}}\n学号：{{vault:student.id}}\n状态：草稿"}"#,
                )],
            },
            MockReply::Calls {
                text: String::new(),
                calls: vec![call(
                    "c3",
                    "read",
                    r#"{"path":"{{vault:student.id}}_cover.md"}"#,
                )],
            },
            MockReply::Calls {
                text: String::new(),
                calls: vec![call(
                    "c4",
                    "patch",
                    r#"{"path":"{{vault:student.id}}_cover.md","old_string":"学号：{{vault:student.id}}\n状态：草稿","new_string":"学号：{{vault:student.id}}\n状态：已定稿"}"#,
                )],
            },
            MockReply::Text("封面已更新完成".into()),
        ],
    ));

    let bus = EventBus::new(64);
    let mut rx = bus.subscribe();
    let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(8))
        .tools(jojo_tools::default_registry_with_vault(
            ShellBackend::GitBash,
            vault.clone(),
        ))
        .approval(ApprovalGateway::builder(Box::new(AutoApprove)).build())
        .vault(vault)
        .ctx(Ctx::new(dir.path()))
        .bus(bus)
        .build();

    let out = agent.run("写并修订封面").await.unwrap();
    assert_eq!(out, "封面已更新完成");

    // 1. 磁盘文件已展开为真实学号文件名与最终定稿内容
    let file_path = dir.path().join("2024001234_cover.md");
    assert!(file_path.exists());
    let disk_content = std::fs::read_to_string(&file_path).unwrap();
    assert_eq!(disk_content, "姓名：张小明\n学号：2024001234\n状态：已定稿");

    // 2. read 返回给 LLM/事件总线的输出全程被折回占位符，绝无真实姓名/学号明文
    let mut saw_read = false;
    while let Ok(ev) = rx.try_recv() {
        if let AgentEvent::ToolEnd { name, output, .. } = ev {
            assert!(!output.content.contains("张小明"));
            assert!(!output.content.contains("2024001234"));
            assert!(!output.content.contains("SuperSecret#99"));
            if name == "read" {
                assert!(output.content.contains("{{vault:student.name}}"));
                assert!(output.content.contains("{{vault:student.id}}"));
                saw_read = true;
            }
        }
    }
    assert!(saw_read);
}
