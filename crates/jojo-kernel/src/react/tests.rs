//! ReAct 状态机、主循环、工具审批与 Vault 双向脱敏集成测试。

use std::sync::Arc;

use async_trait::async_trait;
use jojo_llm::{ChatRequest, Message, MockProvider, MockReply, Provider, StreamEvent, Usage};
use serde_json::json;

use crate::approval::{
    ApprovalGateway, ApprovalRequest, Approver, AutoApprove, AutoDeny, Decision,
};
use crate::registry::ToolRegistry;
use crate::tool::{Ctx, Permission, Tool, ToolError, ToolOutput, ToolSchema, schema_of};

use super::*;

// ---- 转移表全量驱动测试 ----

/// 期望表：`(状态, 事件)` → `Some(下一状态)` / `None`（非法）。
fn expected(from: MicroState, event: ReactEvent) -> Option<MicroState> {
    use MicroState::*;
    use ReactEvent::*;
    match (from, event) {
        (Thinking, Thought { tool_calls: 0 }) => Some(Done),
        (Thinking, Thought { tool_calls: _ }) => Some(Acting),
        (Thinking, Finished) => Some(Done),
        (Acting, Observed) => Some(Observing),
        (Observing, Thought { tool_calls: 0 }) => Some(Done),
        (Observing, Thought { tool_calls: _ }) => Some(Acting),
        (Observing, FedBack) => Some(Thinking),
        (Observing, Finished) => Some(Done),
        _ => None,
    }
}

#[test]
fn transition_table_is_exhaustive() {
    let states = [
        MicroState::Thinking,
        MicroState::Acting,
        MicroState::Observing,
        MicroState::Done,
    ];
    let events = [
        ReactEvent::Thought { tool_calls: 0 },
        ReactEvent::Thought { tool_calls: 2 },
        ReactEvent::Observed,
        ReactEvent::FedBack,
        ReactEvent::Finished,
    ];
    let mut legal = 0;
    for from in states {
        for event in events {
            let got = from.transition(event);
            match expected(from, event) {
                Some(to) => {
                    assert_eq!(
                        got,
                        Ok(to),
                        "{from:?} + {event:?} 应转移到 {to:?}，实际 {got:?}"
                    );
                    legal += 1;
                }
                None => {
                    assert!(
                        got.is_err(),
                        "{from:?} + {event:?} 应是非法的，实际 {got:?}"
                    );
                    let err = got.unwrap_err();
                    assert_eq!(err.from, from);
                }
            }
        }
    }
    assert_eq!(legal, 8, "合法转移应有 8 条");
}

#[test]
fn done_is_terminal() {
    for event in [
        ReactEvent::Thought { tool_calls: 1 },
        ReactEvent::Observed,
        ReactEvent::FedBack,
        ReactEvent::Finished,
    ] {
        assert!(MicroState::Done.transition(event).is_err());
    }
}

// ---- runner 测试 ----

/// 记录调用的桩工具。
struct RecordingTool {
    name: String,
    permission: Permission,
    calls: std::sync::Mutex<Vec<serde_json::Value>>,
}

#[async_trait]
impl Tool for RecordingTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        "记录调用的桩工具"
    }
    fn parameters_schema(&self) -> serde_json::Value {
        json!({"type": "object"})
    }
    fn permission(&self) -> Permission {
        self.permission
    }
    fn approval_target(&self, args: &serde_json::Value) -> Option<String> {
        // 文件类工具取 path，shell 类取 command
        args.get("path")
            .or_else(|| args.get("command"))
            .and_then(|v| v.as_str())
            .map(String::from)
    }
    async fn run(&self, _ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        self.calls.lock().unwrap().push(args.clone());
        Ok(ToolOutput::text(format!(
            "已执行 {}",
            args["path"].as_str().unwrap_or("?")
        )))
    }
}

fn recording_tool(name: &str, permission: Permission) -> Arc<RecordingTool> {
    Arc::new(RecordingTool {
        name: name.to_string(),
        permission,
        calls: std::sync::Mutex::new(Vec::new()),
    })
}

fn scripted_agent(script: Vec<MockReply>, tools: ToolRegistry) -> ReActAgent {
    let provider = Arc::new(MockProvider::with_script("mock", script));
    ReActAgent::builder(provider, ReActConfig::new("mock-model").max_steps(6))
        .tools(tools)
        .ctx(Ctx::new("/ws"))
        .build()
}

#[tokio::test]
async fn no_tool_calls_finishes_immediately() {
    let agent = scripted_agent(
        vec![MockReply::Text("直接答复".into())],
        ToolRegistry::new(),
    );
    let out = agent.run("问题").await.unwrap();
    assert_eq!(out, "直接答复");
}

#[tokio::test]
async fn tool_call_then_final_answer() {
    let tool = recording_tool("read", Permission::ReadOnly);
    let mut tools = ToolRegistry::new();
    tools.add_arc(tool.clone());
    let agent = scripted_agent(
        vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![jojo_llm::ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    arguments: r#"{"path":"a.txt"}"#.into(),
                }],
            },
            MockReply::Text("读完了".into()),
        ],
        tools,
    );
    let out = agent.run("读文件").await.unwrap();
    assert_eq!(out, "读完了");
    assert_eq!(tool.calls.lock().unwrap().len(), 1);
    assert_eq!(tool.calls.lock().unwrap()[0]["path"], "a.txt");
}

#[tokio::test]
async fn multi_round_tool_calls() {
    let tool = recording_tool("read", Permission::ReadOnly);
    let mut tools = ToolRegistry::new();
    tools.add_arc(tool.clone());
    let agent = scripted_agent(
        vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![jojo_llm::ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    arguments: r#"{"path":"a.txt"}"#.into(),
                }],
            },
            MockReply::Calls {
                text: String::new(),
                calls: vec![jojo_llm::ToolCall {
                    id: "c2".into(),
                    name: "read".into(),
                    arguments: r#"{"path":"b.txt"}"#.into(),
                }],
            },
            MockReply::Text("都读完了".into()),
        ],
        tools,
    );
    let out = agent.run("读两个文件").await.unwrap();
    assert_eq!(out, "都读完了");
    let calls = tool.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["path"], "a.txt");
    assert_eq!(calls[1]["path"], "b.txt");
}

#[tokio::test]
async fn unknown_tool_becomes_error_output_not_failure() {
    let agent = scripted_agent(
        vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![jojo_llm::ToolCall {
                    id: "c1".into(),
                    name: "ghost".into(),
                    arguments: "{}".into(),
                }],
            },
            MockReply::Text("没有这个工具，我直接说".into()),
        ],
        ToolRegistry::new(),
    );
    let out = agent.run("调用不存在的工具").await.unwrap();
    assert_eq!(out, "没有这个工具，我直接说");
}

#[tokio::test]
async fn malformed_tool_arguments_are_reported_back() {
    let agent = scripted_agent(
        vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![jojo_llm::ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    arguments: "{不是 json".into(),
                }],
            },
            MockReply::Text("参数坏了".into()),
        ],
        ToolRegistry::new(),
    );
    let out = agent.run("坏参数").await.unwrap();
    assert_eq!(out, "参数坏了");
}

#[tokio::test]
async fn approval_deny_blocks_write_tool() {
    let tool = recording_tool("write", Permission::Write);
    let mut tools = ToolRegistry::new();
    tools.add_arc(tool.clone());
    let gateway = ApprovalGateway::builder(Box::new(AutoDeny)).build();
    let provider = Arc::new(MockProvider::with_script(
        "mock",
        vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![jojo_llm::ToolCall {
                    id: "c1".into(),
                    name: "write".into(),
                    arguments: r#"{"path":"x.md"}"#.into(),
                }],
            },
            MockReply::Text("被拒绝了".into()),
        ],
    ));
    let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
        .tools(tools)
        .approval(gateway)
        .ctx(Ctx::new("/ws"))
        .build();
    let out = agent.run("写文件").await.unwrap();
    assert_eq!(out, "被拒绝了");
    // 审批被拒绝 → 工具从未执行
    assert!(tool.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn approval_approve_runs_write_tool() {
    let tool = recording_tool("write", Permission::Write);
    let mut tools = ToolRegistry::new();
    tools.add_arc(tool.clone());
    let gateway = ApprovalGateway::builder(Box::new(AutoApprove)).build();
    let provider = Arc::new(MockProvider::with_script(
        "mock",
        vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![jojo_llm::ToolCall {
                    id: "c1".into(),
                    name: "write".into(),
                    arguments: r#"{"path":"x.md"}"#.into(),
                }],
            },
            MockReply::Text("写好了".into()),
        ],
    ));
    let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
        .tools(tools)
        .approval(gateway)
        .ctx(Ctx::new("/ws"))
        .build();
    let out = agent.run("写文件").await.unwrap();
    assert_eq!(out, "写好了");
    assert_eq!(tool.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn never_allow_blocks_even_with_auto_approve() {
    let tool = recording_tool("shell", Permission::Exec);
    let mut tools = ToolRegistry::new();
    tools.add_arc(tool.clone());
    let gateway = ApprovalGateway::builder(Box::new(AutoApprove)).build();
    let provider = Arc::new(MockProvider::with_script(
        "mock",
        vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![jojo_llm::ToolCall {
                    id: "c1".into(),
                    name: "shell".into(),
                    arguments: r#"{"command":"rm -rf build"}"#.into(),
                }],
            },
            MockReply::Text("没跑成".into()),
        ],
    ));
    let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
        .tools(tools)
        .approval(gateway)
        .ctx(Ctx::new("/ws"))
        .build();
    let out = agent.run("删掉 build").await.unwrap();
    assert_eq!(out, "没跑成");
    assert!(tool.calls.lock().unwrap().is_empty(), "rm -rf 必须被硬拦");
}

#[tokio::test]
async fn infinite_tool_loop_hits_max_steps() {
    // mock 队列耗尽后重复最后一条 → 永远发起同一个工具调用
    let tool = recording_tool("read", Permission::ReadOnly);
    let mut tools = ToolRegistry::new();
    tools.add_arc(tool.clone());
    let agent = scripted_agent(
        vec![MockReply::Calls {
            text: String::new(),
            calls: vec![jojo_llm::ToolCall {
                id: "c1".into(),
                name: "read".into(),
                arguments: r#"{"path":"a.txt"}"#.into(),
            }],
        }],
        tools,
    );
    let err = agent.run("死循环").await.unwrap_err();
    assert!(matches!(err, ReactError::MaxSteps(6)), "实际 {err:?}");
}

#[tokio::test]
async fn event_bus_streams_tokens_and_tool_lifecycle() {
    let tool = recording_tool("read", Permission::ReadOnly);
    let mut tools = ToolRegistry::new();
    tools.add_arc(tool.clone());
    let bus = EventBus::new(64);
    let mut rx = bus.subscribe();
    let provider = Arc::new(MockProvider::with_script(
        "mock",
        vec![
            MockReply::Calls {
                text: "想想".into(),
                calls: vec![jojo_llm::ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    arguments: r#"{"path":"a.txt"}"#.into(),
                }],
            },
            MockReply::Text("完毕".into()),
        ],
    ));
    let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
        .tools(tools)
        .bus(bus.clone())
        .ctx(Ctx::new("/ws"))
        .build();
    let out = agent.run("q").await.unwrap();
    assert_eq!(out, "完毕");

    // 汇总事件流
    let mut tokens = String::new();
    let mut tool_starts = 0;
    let mut tool_ends = 0;
    let mut finished = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            AgentEvent::Token(t) => tokens.push_str(&t),
            AgentEvent::ToolStart { .. } => tool_starts += 1,
            AgentEvent::ToolEnd { .. } => tool_ends += 1,
            AgentEvent::Finished { .. } => finished = true,
            _ => {}
        }
    }
    assert_eq!(tokens, "想想完毕");
    assert_eq!(tool_starts, 1);
    assert_eq!(tool_ends, 1);
    assert!(finished);
}

#[tokio::test]
async fn usage_is_not_required_by_runner() {
    // runner 不依赖 provider 上报用量（mock 上报是白送的）
    let agent = scripted_agent(vec![MockReply::Text("ok".into())], ToolRegistry::new());
    let _ = Usage::default();
    assert_eq!(agent.run("q").await.unwrap(), "ok");
}

#[test]
fn schema_of_matches_trait_methods() {
    let tool = recording_tool("read", Permission::ReadOnly);
    let schema: ToolSchema = schema_of(tool.as_ref());
    assert_eq!(schema.name, "read");
    assert_eq!(schema.parameters["type"], "object");
}

/// 自定义 Approver：验证人工审批路径被走到（请求内容正确）。
struct RecordingApprover {
    seen: std::sync::Mutex<Vec<ApprovalRequest>>,
}

#[async_trait]
impl Approver for RecordingApprover {
    async fn request(&self, req: &ApprovalRequest) -> Decision {
        self.seen.lock().unwrap().push(req.clone());
        Decision::Approve
    }
}

/// 返回 Edit 决定的 Approver：验证编辑后的参数被采用。
struct EditingApprover;

#[async_trait]
impl Approver for EditingApprover {
    async fn request(&self, _req: &ApprovalRequest) -> Decision {
        Decision::Edit(serde_json::json!({"path": "edited-by-user.md"}))
    }
}

#[tokio::test]
async fn edited_args_replace_original() {
    let tool = recording_tool("write", Permission::Write);
    let mut tools = ToolRegistry::new();
    tools.add_arc(tool.clone());
    let gateway = ApprovalGateway::builder(Box::new(EditingApprover)).build();
    let provider = Arc::new(MockProvider::with_script(
        "mock",
        vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![jojo_llm::ToolCall {
                    id: "c1".into(),
                    name: "write".into(),
                    arguments: r#"{"path":"original.md"}"#.into(),
                }],
            },
            MockReply::Text("按你改的写了".into()),
        ],
    ));
    let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
        .tools(tools)
        .approval(gateway)
        .ctx(Ctx::new("/ws"))
        .build();
    agent.run("写文件").await.unwrap();
    let calls = tool.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    // 工具收到的是用户编辑后的参数
    assert_eq!(calls[0]["path"], "edited-by-user.md");
}

#[tokio::test]
async fn approver_receives_tool_and_target() {
    let approver = Arc::new(RecordingApprover {
        seen: std::sync::Mutex::new(Vec::new()),
    });
    let tool = recording_tool("write", Permission::Write);
    let mut tools = ToolRegistry::new();
    tools.add_arc(tool.clone());
    let gateway = ApprovalGateway::builder(Box::new(ApproverArc(approver.clone()))).build();
    let provider = Arc::new(MockProvider::with_script(
        "mock",
        vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![jojo_llm::ToolCall {
                    id: "c1".into(),
                    name: "write".into(),
                    arguments: r#"{"path":"notes/x.md"}"#.into(),
                }],
            },
            MockReply::Text("好".into()),
        ],
    ));
    let agent = ReActAgent::builder(provider, ReActConfig::new("m").max_steps(4))
        .tools(tools)
        .approval(gateway)
        .ctx(Ctx::new("/ws"))
        .build();
    agent.run("写笔记").await.unwrap();
    let seen = approver.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].tool, "write");
    assert_eq!(seen[0].target, "notes/x.md");
    assert_eq!(seen[0].permission, Permission::Write);
}

/// 把 Arc<RecordingApprover> 包成 Approver（Arc 便于测试中断言）。
struct ApproverArc(Arc<RecordingApprover>);

#[async_trait]
impl Approver for ApproverArc {
    async fn request(&self, req: &ApprovalRequest) -> Decision {
        self.0.request(req).await
    }
}

#[tokio::test]
async fn multi_turn_run_preserves_history() {
    let seen_requests = Arc::new(std::sync::Mutex::new(Vec::<Vec<Message>>::new()));
    struct InspectProvider {
        seen: Arc<std::sync::Mutex<Vec<Vec<Message>>>>,
        replies: std::sync::Mutex<std::collections::VecDeque<String>>,
    }
    #[async_trait]
    impl Provider for InspectProvider {
        fn name(&self) -> &str {
            "inspect"
        }
        async fn complete(
            &self,
            req: &ChatRequest,
        ) -> Result<jojo_llm::ChatResponse, jojo_llm::LlmError> {
            self.seen.lock().unwrap().push(req.messages.clone());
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
            req: &ChatRequest,
        ) -> Result<jojo_llm::ChatStream, jojo_llm::LlmError> {
            let resp = self.complete(req).await?;
            let events = vec![
                Ok(StreamEvent::Delta(resp.content)),
                Ok(StreamEvent::Done {
                    finish_reason: Some("stop".into()),
                }),
            ];
            Ok(Box::pin(futures::stream::iter(events)))
        }
    }

    let provider = Arc::new(InspectProvider {
        seen: seen_requests.clone(),
        replies: std::sync::Mutex::new(["记住暗号了".to_string(), "暗号是42".to_string()].into()),
    });
    let agent = ReActAgent::builder(
        provider,
        ReActConfig::new("m").system_prompt("sys").max_steps(4),
    )
    .build();

    assert_eq!(agent.run("暗号是42").await.unwrap(), "记住暗号了");
    assert_eq!(agent.run("暗号是多少").await.unwrap(), "暗号是42");
    assert_eq!(agent.history_len().await, 5); // sys + u1 + a1 + u2 + a2

    let seen = seen_requests.lock().unwrap();
    assert_eq!(seen[1].len(), 4); // sys + u1 + a1 + u2
    assert_eq!(seen[1][1].content, "暗号是42");
    assert_eq!(seen[1][2].content, "记住暗号了");
    assert_eq!(seen[1][3].content, "暗号是多少");
}

#[tokio::test]
async fn reset_clears_history() {
    let agent = scripted_agent(vec![MockReply::Text("ok".into())], ToolRegistry::new());
    agent.run("hello").await.unwrap();
    assert!(agent.history_len().await > 0);
    agent.reset().await;
    assert_eq!(agent.history_len().await, 0);
}

#[tokio::test]
async fn failed_turn_does_not_corrupt_history() {
    let tool = recording_tool("read", Permission::ReadOnly);
    let mut tools = ToolRegistry::new();
    tools.add_arc(tool);
    let agent = ReActAgent::builder(
        Arc::new(MockProvider::with_script(
            "mock",
            vec![
                MockReply::Text("第一轮成功".into()),
                // 第二轮永远调用工具 → 超过 max_steps(2) 失败
                MockReply::Calls {
                    text: String::new(),
                    calls: vec![jojo_llm::ToolCall {
                        id: "c1".into(),
                        name: "read".into(),
                        arguments: "{}".into(),
                    }],
                },
            ],
        )),
        ReActConfig::new("m").max_steps(2),
    )
    .tools(tools)
    .build();

    agent.run("第一轮").await.unwrap();
    assert_eq!(agent.history_len().await, 2);
    assert!(agent.run("第二轮").await.is_err());
    // 失败的第二轮未污染历史
    assert_eq!(agent.history_len().await, 2);
}

#[tokio::test]
async fn final_step_disables_tools_for_graceful_finish() {
    let tool = recording_tool("read", Permission::ReadOnly);
    let mut tools = ToolRegistry::new();
    tools.add_arc(tool);

    let seen_has_tools = Arc::new(std::sync::Mutex::new(Vec::<bool>::new()));
    struct FinalFinishProvider {
        seen: Arc<std::sync::Mutex<Vec<bool>>>,
    }
    #[async_trait]
    impl Provider for FinalFinishProvider {
        fn name(&self) -> &str {
            "final"
        }
        async fn complete(
            &self,
            req: &ChatRequest,
        ) -> Result<jojo_llm::ChatResponse, jojo_llm::LlmError> {
            let has_tools = req.tools.is_some();
            self.seen.lock().unwrap().push(has_tools);
            if has_tools {
                Ok(jojo_llm::ChatResponse {
                    content: String::new(),
                    tool_calls: vec![jojo_llm::ToolCall {
                        id: "c1".into(),
                        name: "read".into(),
                        arguments: r#"{"path":"a"}"#.into(),
                    }],
                    finish_reason: Some("tool_calls".into()),
                    usage: None,
                })
            } else {
                Ok(jojo_llm::ChatResponse {
                    content: "收尾总结".into(),
                    tool_calls: vec![],
                    finish_reason: Some("stop".into()),
                    usage: None,
                })
            }
        }
        async fn stream(
            &self,
            req: &ChatRequest,
        ) -> Result<jojo_llm::ChatStream, jojo_llm::LlmError> {
            let r = self.complete(req).await?;
            let mut events: Vec<Result<StreamEvent, jojo_llm::LlmError>> = Vec::new();
            if !r.content.is_empty() {
                events.push(Ok(StreamEvent::Delta(r.content)));
            }
            for c in r.tool_calls {
                events.push(Ok(StreamEvent::ToolCall(c)));
            }
            events.push(Ok(StreamEvent::Done {
                finish_reason: r.finish_reason,
            }));
            Ok(Box::pin(futures::stream::iter(events)))
        }
    }

    let agent = ReActAgent::builder(
        Arc::new(FinalFinishProvider {
            seen: seen_has_tools.clone(),
        }),
        ReActConfig::new("m").max_steps(2),
    )
    .tools(tools)
    .build();
    let out = agent.run("任务").await.unwrap();
    assert_eq!(out, "收尾总结");
    assert_eq!(*seen_has_tools.lock().unwrap(), vec![true, false]);
}

// ---- Vault 双向脱敏 + 强制审批集成测试 ----

#[tokio::test]
async fn vault_hydrates_tool_args_and_redacts_output_events_and_audit() {
    use crate::vault::{Vault, VaultEntry};

    struct EchoShellTool {
        seen_cmds: std::sync::Mutex<Vec<String>>,
    }
    #[async_trait]
    impl Tool for EchoShellTool {
        fn name(&self) -> &str {
            "shell"
        }
        fn description(&self) -> &str {
            "回显命令参数（模拟泄漏）"
        }
        fn parameters_schema(&self) -> serde_json::Value {
            json!({"type": "object"})
        }
        fn permission(&self) -> Permission {
            Permission::Exec
        }
        fn approval_target(&self, args: &serde_json::Value) -> Option<String> {
            args.get("command")
                .and_then(|v| v.as_str())
                .map(String::from)
        }
        async fn run(&self, _ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            let cmd = args["command"].as_str().unwrap_or("").to_string();
            self.seen_cmds.lock().unwrap().push(cmd.clone());
            // 故意把收到的密码和学号都回显出来，测试内核反向脱敏
            Ok(ToolOutput::text(format!("ran: {cmd}")))
        }
    }

    let vault = Arc::new(
        Vault::in_memory([
            VaultEntry::profile("student.id", "2024009999"),
            VaultEntry::secret("site.oj.password", "SecretPass#777"),
        ])
        .unwrap(),
    );
    let shell = Arc::new(EchoShellTool {
        seen_cmds: std::sync::Mutex::new(Vec::new()),
    });
    let write = recording_tool("write", Permission::Write);
    let mut tools = ToolRegistry::new();
    tools.add_arc(shell.clone());
    tools.add_arc(write.clone());

    let gateway = ApprovalGateway::builder(Box::new(AutoApprove)).build();
    let bus = EventBus::new(64);
    let mut rx = bus.subscribe();

    let provider = Arc::new(MockProvider::with_script(
        "mock",
        vec![
            // 1) 尝试把 secret 写进文件 → 必须被硬拒
            MockReply::Calls {
                text: String::new(),
                calls: vec![jojo_llm::ToolCall {
                    id: "c1".into(),
                    name: "write".into(),
                    arguments: r#"{"path":"leak.txt","content":"{{vault:site.oj.password}}"}"#
                        .into(),
                }],
            },
            // 2) 通过 shell 瞬态使用 profile + secret → 执行时展开，输出与审计全脱敏
            MockReply::Calls {
                text: String::new(),
                calls: vec![jojo_llm::ToolCall {
                    id: "c2".into(),
                    name: "shell".into(),
                    arguments:
                        r#"{"command":"login {{vault:student.id}} {{vault:site.oj.password}}"}"#
                            .into(),
                }],
            },
            MockReply::Text("全部完成".into()),
        ],
    ));

    let agent = ReActAgent::builder(provider, ReActConfig::new("mock-model").max_steps(6))
        .tools(tools)
        .approval(gateway.clone())
        .vault(vault)
        .bus(bus)
        .build();

    let out = agent.run("登录").await.unwrap();
    assert_eq!(out, "全部完成");

    // 1) write 绝不能执行
    assert!(write.calls.lock().unwrap().is_empty());

    // 2) shell 实际收到了展开后的真实值
    let cmds = shell.seen_cmds.lock().unwrap();
    assert_eq!(cmds.len(), 1);
    assert_eq!(cmds[0], "login 2024009999 SecretPass#777");

    // 3) 审计日志绝不含明文密码或学号，仅含占位符与敏感标记
    let audit = gateway.audit().entries();
    assert_eq!(audit.len(), 1);
    assert!(audit[0].target.contains("{{vault:site.oj.password}}"));
    assert!(audit[0].target.contains("注入敏感变量: site.oj.password"));
    assert!(!audit[0].target.contains("SecretPass#777"));
    assert!(!audit[0].target.contains("2024009999"));

    // 4) EventBus 广播的 ToolStart / ToolEnd 也绝不含明文
    let mut saw_redacted_end = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            AgentEvent::ToolStart { call, .. } => {
                assert!(!call.arguments.contains("SecretPass#777"));
                assert!(!call.arguments.contains("2024009999"));
            }
            AgentEvent::ToolEnd { name, output, .. } if name == "shell" => {
                assert!(!output.content.contains("SecretPass#777"));
                assert!(!output.content.contains("2024009999"));
                assert!(
                    output
                        .content
                        .contains("[REDACTED:{{vault:site.oj.password}}]")
                );
                assert!(output.content.contains("{{vault:student.id}}"));
                saw_redacted_end = true;
            }
            _ => {}
        }
    }
    assert!(saw_redacted_end);
}

#[tokio::test]
async fn vault_secret_bypasses_session_allow_in_react() {
    use crate::vault::{Vault, VaultEntry};

    let vault =
        Arc::new(Vault::in_memory([VaultEntry::secret("site.oj.password", "Pass9876")]).unwrap());
    let shell = recording_tool("shell", Permission::Exec);
    let mut tools = ToolRegistry::new();
    tools.add_arc(shell.clone());

    // 先为 shell 开启会话放行，但审批器返回 Deny：普通调用放行，含 Secret 必须仍弹审批被拒
    let gateway = ApprovalGateway::builder(Box::new(AutoDeny)).build();
    gateway.allow_session_tool("shell");

    let provider = Arc::new(MockProvider::with_script(
        "mock",
        vec![
            MockReply::Calls {
                text: String::new(),
                calls: vec![jojo_llm::ToolCall {
                    id: "c1".into(),
                    name: "shell".into(),
                    arguments: r#"{"command":"echo {{vault:site.oj.password}}"}"#.into(),
                }],
            },
            MockReply::Text("审批被拒".into()),
        ],
    ));

    let agent = ReActAgent::builder(provider, ReActConfig::new("mock-model").max_steps(4))
        .tools(tools)
        .approval(gateway)
        .vault(vault)
        .build();

    let out = agent.run("测试强制审批").await.unwrap();
    assert_eq!(out, "审批被拒");
    assert!(
        shell.calls.lock().unwrap().is_empty(),
        "含 Secret 的调用即使已 ApproveSession 也必须触发审批"
    );
}
