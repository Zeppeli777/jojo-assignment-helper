//! 这里只持有正在执行的作业 ID 与一次性回执。Phase、游标和审批规则均由 Host 驱动。
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::sync::{Arc, Mutex, MutexGuard};

use http::StatusCode;
use jojo_app::{
    AgentEvent, ApprovalPrompt, Decision,
    work::{Checkpoint, WorkCommand, WorkEvent, WorkOutcome, WorkflowEvents},
};
use jojo_kernel::approval::now_ms;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::{broadcast, watch};
use uuid::Uuid;

use crate::{Router, api::ApiError};

pub(crate) struct Hub {
    jobs: Mutex<BTreeMap<String, Option<Ticket>>>,
    pub events: broadcast::Sender<Arc<str>>,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            jobs: Mutex::default(),
            events: broadcast::channel(512).0,
        }
    }
}

enum Prompt {
    Node(Checkpoint),
    Tool(ApprovalPrompt),
}

struct Ticket {
    id: String,
    prompt: Prompt,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Action {
    Approve {},
    Reject {},
    Edit { args: Map<String, Value> },
}

impl Hub {
    fn jobs(&self) -> MutexGuard<'_, BTreeMap<String, Option<Ticket>>> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn running(&self, id: &str) -> bool {
        self.jobs().contains_key(id)
    }

    pub fn running_ids(&self) -> BTreeSet<String> {
        self.jobs().keys().cloned().collect()
    }

    pub fn pending(&self) -> Vec<Value> {
        self.jobs().iter().filter_map(|(workflow_id, slot)| {
            let ticket = slot.as_ref()?;
            let mut value = match &ticket.prompt {
                Prompt::Node(cp) => json!({"kind":"checkpoint", "node":cp.node, "output":cp.output, "summary":cp.summary}),
                Prompt::Tool(p) => json!({"kind":"tool", "request":p.request}),
            };
            value["id"] = json!(ticket.id);
            value["workflow_id"] = json!(workflow_id);
            Some(value)
        }).collect()
    }

    fn request(&self, workflow: &str, prompt: Prompt) {
        let id = Uuid::new_v4().to_string();
        let kind = match &prompt {
            Prompt::Node(_) => "checkpoint",
            Prompt::Tool(_) => "tool",
        };
        let mut jobs = self.jobs();
        if let Some(slot @ None) = jobs.get_mut(workflow) {
            *slot = Some(Ticket {
                id: id.clone(),
                prompt,
            });
            self.send(workflow, "approval:requested", json!({"id":id,"kind":kind}));
        }
    }

    pub fn resolve(&self, id: &str, action: Action) -> Result<(), ApiError> {
        let mut jobs = self.jobs();
        let stale = ApiError(StatusCode::CONFLICT, "审批已失效，请重新查询队列");
        let (workflow, slot) = jobs
            .iter_mut()
            .find(|(_, slot)| slot.as_ref().is_some_and(|p| p.id == id))
            .ok_or(stale)?;
        let decision = match action {
            Action::Approve {} => Decision::Approve,
            Action::Reject {} => Decision::Deny,
            Action::Edit { args } => {
                if args.is_empty()
                    || !matches!(
                        slot,
                        Some(Ticket {
                            prompt: Prompt::Tool(_),
                            ..
                        })
                    )
                {
                    return Err(ApiError(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "只有工具审批可编辑非空参数对象",
                    ));
                }
                Decision::Edit(Value::Object(args))
            }
        };
        // 先验证再消费。互斥区内不 await，多个窗口同时提交也只会消耗一次回执。
        let ticket = slot.take().ok_or(ApiError::INTERNAL)?;
        let delivered = match ticket.prompt {
            Prompt::Node(cp) => cp.reply.send(decision.is_approved()).is_ok(),
            Prompt::Tool(p) => p.reply.send(decision).is_ok(),
        };
        if !delivered {
            return Err(ApiError(StatusCode::GONE, "任务已结束"));
        }
        // 回执投递成功不代表通过了引擎的二次检查，最终状态以 Host 为准。
        self.send(workflow, "approval:resolved", json!({"id":id}));
        Ok(())
    }

    fn send(&self, workflow_id: &str, kind: &str, data: Value) {
        if self.events.receiver_count() == 0 {
            return;
        }
        let event =
            json!({"type":kind, "timestamp":now_ms(), "workflow_id":workflow_id, "data":data});
        let _ = self.events.send(event.to_string().into());
    }

    /// 保留事件类型和进度，不广播作业正文、工具参数、秘密值、异常堆栈或工具输出。
    fn agent(&self, id: &str, event: AgentEvent) {
        let (kind, data) = match event {
            AgentEvent::State { from, to } => (
                "agent:state",
                json!({"from":from.as_str(),"to":to.as_str()}),
            ),
            AgentEvent::Token(text) => ("agent:token", json!({"chars":text.chars().count()})),
            AgentEvent::Thought { tool_calls, .. } => {
                ("agent:thought", json!({"tool_calls":tool_calls}))
            }
            AgentEvent::ToolStart {
                call,
                permission,
                needs_approval,
            } => (
                "tool:started",
                json!({"tool":call.name,"permission":permission,"needs_approval":needs_approval}),
            ),
            AgentEvent::ToolEnd {
                name,
                output,
                duration_ms,
                ..
            } => (
                "tool:finished",
                json!({"tool":name, "is_error":output.is_error, "duration_ms":duration_ms}),
            ),
            AgentEvent::Approval {
                request,
                decision,
                source,
            } => (
                "tool:approval",
                json!({"tool":request.tool,"approved":decision.is_approved(),"source":source}),
            ),
            AgentEvent::Usage(usage) => ("agent:usage", json!(usage)),
            AgentEvent::Finished { .. } => ("agent:finished", json!({})),
            AgentEvent::Failed { .. } => ("agent:failed", json!({})),
        };
        self.send(id, kind, data);
    }
}

impl Router {
    pub(super) fn start(&self, command: WorkCommand) -> Result<(), ApiError> {
        let id = command.id().to_owned();
        {
            let mut jobs = self.hub.jobs();
            if jobs.len() >= 32 {
                return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "并行作业已达上限"));
            }
            if cfg!(windows) && jobs.keys().any(|k| k.to_lowercase() == id.to_lowercase()) {
                return Err(ApiError::CONFLICT);
            }
            match jobs.entry(id.clone()) {
                Entry::Occupied(_) => return Err(ApiError::CONFLICT),
                Entry::Vacant(v) => v.insert(None),
            };
        }
        let active = Active {
            id,
            hub: self.hub.clone(),
        };
        let stream = self.host.start_observed(command)?;
        active
            .hub
            .send(&active.id, "workflow:state", json!({"running":true}));
        tokio::spawn(active.observe(stream, self.lifetime.subscribe()));
        Ok(())
    }
}

/// 准备失败、任务取消和正常结束都释放当前作业，不影响其他作业的回执。
struct Active {
    id: String,
    hub: Arc<Hub>,
}

impl Drop for Active {
    fn drop(&mut self) {
        self.hub.jobs().remove(&self.id);
    }
}

impl Active {
    // 引擎等待回执时不会产生新的工具事件。先发完该节点的用量和结果，再提示审批。
    fn flush_agent(&self, events: &mut WorkflowEvents) {
        loop {
            match events.agent.try_recv() {
                Ok(event) => self.hub.agent(&self.id, event),
                Err(broadcast::error::TryRecvError::Lagged(n)) => {
                    self.hub
                        .send(&self.id, "stream:lagged", json!({"skipped":n}))
                }
                Err(_) => break,
            }
        }
    }

    async fn observe(self, mut events: WorkflowEvents, mut shutdown: watch::Receiver<()>) {
        let id = self.id.clone();
        let hub = self.hub.clone();
        let mut listening = true;
        let (kind, data) = loop {
            tokio::select! {
                biased;
                _ = shutdown.changed() => return,
                work = events.work.recv() => match work {
                    Some(WorkEvent::NodeStarted {id:node,phase}) => hub.send(&id, "node:state", json!({"node":node,"phase":phase})),
                    Some(WorkEvent::Checkpoint(cp)) => {
                        self.flush_agent(&mut events);
                        hub.request(&id, Prompt::Node(cp));
                    }
                    Some(WorkEvent::Approval(p)) => {
                        self.flush_agent(&mut events);
                        hub.request(&id, Prompt::Tool(p));
                    }
                    Some(WorkEvent::Finished(Ok(WorkOutcome::Archived))) => break ("workflow:completed",json!({})),
                    Some(WorkEvent::Finished(Ok(WorkOutcome::Paused(node)))) => break ("workflow:paused",json!({"node":node})),
                    _ => break ("workflow:failed",json!({"message":"执行失败，请刷新作业并检查卡点或原始定义"})),
                },
                event = events.agent.recv(), if listening => match event {
                    Ok(event) => hub.agent(&id,event),
                    Err(broadcast::error::RecvError::Lagged(n)) => hub.send(&id,"stream:lagged",json!({"skipped":n})),
                    Err(broadcast::error::RecvError::Closed) => listening = false,
                }
            }
        };
        self.flush_agent(&mut events);
        drop(self);
        hub.send(&id, kind, data);
    }
}
