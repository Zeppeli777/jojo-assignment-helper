//! 审批网关（PLAN.md M1-3）。
//!
//! - Write/Exec 级工具调用默认进审批；CLI y/n 先行，TUI 弹窗随后（都是
//!   [`Approver`] 的实现，网关本身不关心前端长什么样）；
//! - glob 白名单自动放行；「永不放行」清单硬拦（`rm -rf` 等）；
//! - 全部决定（含自动放行/硬拦）写 audit log（JSONL，内存或文件）；
//! - 节点级卡点在 M2 落地（Q9）——本模块只管单次工具调用级审批。
//!
//! 匹配语义：白名单/黑名单都是 glob，`*` 允许跨越 `/`（`require_literal_
//! separator = false`），大小写不敏感——黑名单宁可多拦。

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use glob::{MatchOptions, Pattern};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::tool::Permission;

/// 审批决定。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// 批准（按原参数执行）。
    Approve,
    /// 本次会话放行此类工具（后续同名工具自动放行，但仍受永不放行黑名单约束）。
    ApproveSession,
    /// 拒绝（工具不执行，结果以错误形式回喂 LLM）。
    Deny,
    /// 用户编辑参数后批准（TUI/CLI 的 edit 模式）：携带编辑后的参数 JSON。
    Edit(serde_json::Value),
}

impl Decision {
    /// 是否放行（Approve / ApproveSession / Edit 都放行）。
    pub fn is_approved(&self) -> bool {
        matches!(self, Self::Approve | Self::ApproveSession | Self::Edit(_))
    }
}

/// 一次审批请求（由 runner 在调用非只读工具前构造）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApprovalRequest {
    pub tool: String,
    /// 审批目标：文件路径或 shell 命令。
    pub target: String,
    pub permission: Permission,
    /// 完整工具参数（供前端展示/edit）。
    pub args: Value,
}

/// 审批前端。CLI 版在 stdin 上问 y/n；TUI 版把请求转给 UI 弹窗。
#[async_trait]
pub trait Approver: Send + Sync {
    async fn request(&self, req: &ApprovalRequest) -> Decision;
}

/// 永远放行的审批器（测试 / 明确信任的场景用）。
pub struct AutoApprove;

#[async_trait]
impl Approver for AutoApprove {
    async fn request(&self, _req: &ApprovalRequest) -> Decision {
        Decision::Approve
    }
}

/// 永远拒绝的审批器。
pub struct AutoDeny;

#[async_trait]
impl Approver for AutoDeny {
    async fn request(&self, _req: &ApprovalRequest) -> Decision {
        Decision::Deny
    }
}

// ---------------------------------------------------------------- audit log

/// 一条审计记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditEntry {
    /// Unix 毫秒时间戳。
    pub ts_ms: u64,
    pub tool: String,
    pub target: String,
    pub permission: Permission,
    pub decision: Decision,
    /// 工具决定来源或节点审批（checkpoint / checkpoint_stale）。
    pub source: String,
}

enum AuditSink {
    Memory(Mutex<Vec<AuditEntry>>),
    File(Mutex<std::fs::File>),
}

/// 审计日志：全部审批决定落这里（内存或文件 JSONL）。
pub struct AuditLog {
    sink: AuditSink,
}

impl std::fmt::Debug for AuditLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.sink {
            AuditSink::Memory(_) => f.debug_struct("AuditLog").field("sink", &"memory").finish(),
            AuditSink::File(_) => f.debug_struct("AuditLog").field("sink", &"file").finish(),
        }
    }
}

impl AuditLog {
    /// 内存审计（测试用）。
    pub fn memory() -> Self {
        Self {
            sink: AuditSink::Memory(Mutex::new(Vec::new())),
        }
    }

    /// 文件审计（JSONL 追加写）。
    pub fn file(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        Ok(Self {
            sink: AuditSink::File(Mutex::new(file)),
        })
    }

    /// 记录一条决定。写失败只告警不阻断（审批本身已经完成）。
    pub fn record(&self, entry: AuditEntry) {
        match &self.sink {
            AuditSink::Memory(entries) => {
                entries.lock().expect("audit 锁中毒").push(entry);
            }
            AuditSink::File(file) => {
                use std::io::Write;
                let mut file = file.lock().expect("audit 锁中毒");
                let line = serde_json::to_string(&entry).expect("AuditEntry 序列化不应失败");
                if let Err(e) = writeln!(file, "{line}") {
                    tracing::warn!(error = %e, "audit log 写入失败");
                }
            }
        }
    }

    /// 取出全部记录（仅内存 sink 有意义；文件 sink 返回空表）。
    pub fn entries(&self) -> Vec<AuditEntry> {
        match &self.sink {
            AuditSink::Memory(entries) => entries.lock().expect("audit 锁中毒").clone(),
            AuditSink::File(_) => Vec::new(),
        }
    }
}

/// 当前 Unix 毫秒时间戳。
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------- gateway

/// glob 匹配选项：`*` 跨 `/`、大小写不敏感（见模块文档）。
fn match_options() -> MatchOptions {
    MatchOptions {
        case_sensitive: false,
        require_literal_separator: false,
        require_literal_leading_dot: false,
    }
}

fn matches_any(patterns: &[Pattern], target: &str) -> bool {
    let opts = match_options();
    patterns.iter().any(|p| p.matches_with(target, opts))
}

/// 默认「永不放行」清单：破坏性命令，任何模式下硬拦。
pub fn default_never_allow() -> Vec<&'static str> {
    vec![
        "rm -rf *",
        "rm -fr *",
        "rm -r *",
        "rm -R *",
        "del /s *",
        "deltree*",
        "format *",
        "mkfs*",
        "dd if=*",
        "> /dev/sd*",
        "shutdown*",
        "reboot*",
        "diskpart*",
        ":(){*",
        "chmod -R 777 /*",
    ]
}

/// 网关内部状态（多节点引擎跨节点共享：session 记忆与 audit 是同一条链）。
struct GatewayInner {
    whitelist: Vec<Pattern>,
    never_allow: Vec<Pattern>,
    approver: Box<dyn Approver>,
    audit: AuditLog,
    /// 用户选择「本次会话内放行同类目标」后记忆的模式。
    session_allowed: Mutex<Vec<Pattern>>,
    /// 用户选择「本次会话放行此类工具」后记忆的工具名。
    session_allowed_tools: Mutex<HashSet<String>>,
    /// 可选事件广播（TUI 展示审批动态；与 ReActAgent 的 EventBus 同源）。
    events: Option<tokio::sync::broadcast::Sender<crate::react::AgentEvent>>,
}

/// 审批网关（Clone 廉价：内部 Arc，跨 workflow 节点共享同一份状态）。
#[derive(Clone)]
pub struct ApprovalGateway {
    inner: Arc<GatewayInner>,
}

impl std::fmt::Debug for ApprovalGateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApprovalGateway")
            .field("whitelist", &self.inner.whitelist.len())
            .field("never_allow", &self.inner.never_allow.len())
            .finish_non_exhaustive()
    }
}

/// [`ApprovalGateway`] 构建器。
pub struct ApprovalGatewayBuilder {
    whitelist: Vec<Pattern>,
    never_allow: Vec<Pattern>,
    approver: Box<dyn Approver>,
    audit: AuditLog,
    events: Option<tokio::sync::broadcast::Sender<crate::react::AgentEvent>>,
}

impl ApprovalGateway {
    pub fn builder(approver: Box<dyn Approver>) -> ApprovalGatewayBuilder {
        ApprovalGatewayBuilder {
            whitelist: Vec::new(),
            never_allow: default_never_allow()
                .into_iter()
                .map(|p| Pattern::new(p).expect("内置黑名单模式编译失败"))
                .collect(),
            approver,
            audit: AuditLog::memory(),
            events: None,
        }
    }

    pub fn audit(&self) -> &AuditLog {
        &self.inner.audit
    }

    /// 记忆「本次会话放行该工具名」（仍受永不放行黑名单约束）。
    pub fn allow_session_tool(&self, tool: &str) {
        self.inner
            .session_allowed_tools
            .lock()
            .expect("session_tools 锁中毒")
            .insert(tool.to_string());
    }

    /// 核心判定。返回决定并写审计；不 panic。
    ///
    /// 优先级：永不放行清单 > 本会话记忆 > 白名单 > 人工审批。
    pub async fn check(
        &self,
        tool: &str,
        target: &str,
        permission: Permission,
        args: Value,
    ) -> Decision {
        self.check_with_options(tool, target, permission, args, false)
            .await
    }

    /// 带选项的核心判定。
    ///
    /// 当 `force_prompt = true`（例如参数包含 Vault `Secret` 敏感凭证注入）时，
    /// 跳过本会话放行记忆与白名单，在通过「永不放行」硬黑名单后直接送入审批器。
    pub async fn check_with_options(
        &self,
        tool: &str,
        target: &str,
        permission: Permission,
        args: Value,
        force_prompt: bool,
    ) -> Decision {
        self.check_target(
            ApprovalRequest {
                tool: tool.to_string(),
                target: target.to_string(),
                permission,
                args,
            },
            force_prompt,
            |args| {
                args.get("command")
                    .or_else(|| args.get("path"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            },
        )
        .await
    }

    /// 编辑参数后用工具自己的目标规则再次检查。硬拦决定写入相同的审计链。
    pub(crate) async fn check_target(
        &self,
        mut request: ApprovalRequest,
        force_prompt: bool,
        edited_target: impl FnOnce(&Value) -> Option<String> + Send,
    ) -> Decision {
        let tool = request.tool.as_str();
        let target = request.target.as_str();

        // 1. 永不放行：硬拦
        if self.forbidden(target) {
            self.decide(&request, &Decision::Deny, "never_list");
            return Decision::Deny;
        }
        if !force_prompt {
            // 2. 本会话已放行的工具名或同类目标
            {
                let tools = self
                    .inner
                    .session_allowed_tools
                    .lock()
                    .expect("session_tools 锁中毒");
                if tools.contains(tool) {
                    drop(tools);
                    self.decide(&request, &Decision::Approve, "session");
                    return Decision::Approve;
                }
                drop(tools);

                let session = self.inner.session_allowed.lock().expect("session 锁中毒");
                if matches_any(&session, target) {
                    drop(session);
                    self.decide(&request, &Decision::Approve, "session");
                    return Decision::Approve;
                }
            }
            // 3. 白名单自动放行
            if matches_any(&self.inner.whitelist, target) {
                self.decide(&request, &Decision::Approve, "whitelist");
                return Decision::Approve;
            }
        }
        // 4. 人工审批
        let decision = self.inner.approver.request(&request).await;
        if let Decision::Edit(args) = &decision {
            let edited = edited_target(args).unwrap_or_else(|| args.to_string());
            if self.forbidden(&edited) {
                request.target = edited;
                request.args = args.clone();
                self.decide(&request, &Decision::Deny, "never_list");
                return Decision::Deny;
            }
        }
        if !force_prompt && matches!(decision, Decision::ApproveSession) {
            self.allow_session_tool(tool);
        }
        self.decide(&request, &decision, "user");
        decision
    }

    pub(crate) fn forbidden(&self, target: &str) -> bool {
        matches_any(&self.inner.never_allow, target)
            || matches_any(&self.inner.never_allow, target.trim_start())
    }

    fn decide(&self, request: &ApprovalRequest, decision: &Decision, source: &'static str) {
        let source = source.to_string();
        tracing::info!(
            tool = %request.tool,
            target = %request.target,
            permission = %request.permission.as_str(),
            decision = ?decision,
            %source,
            "审批决定"
        );
        self.inner.audit.record(AuditEntry {
            ts_ms: now_ms(),
            tool: request.tool.clone(),
            target: request.target.clone(),
            permission: request.permission,
            decision: decision.clone(),
            source: source.clone(),
        });
        if let Some(tx) = &self.inner.events {
            let _ = tx.send(crate::react::AgentEvent::Approval {
                request: request.clone(),
                decision: decision.clone(),
                source,
            });
        }
    }
}

impl ApprovalGatewayBuilder {
    /// 白名单模式（glob）。
    pub fn whitelist(mut self, patterns: &[&str]) -> Self {
        self.whitelist = patterns
            .iter()
            .map(|p| Pattern::new(p).unwrap_or_else(|e| panic!("白名单模式 {p:?} 编译失败: {e}")))
            .collect();
        self
    }

    /// 追加「永不放行」模式。
    pub fn never_allow(mut self, patterns: &[&str]) -> Self {
        for p in patterns {
            self.never_allow
                .push(Pattern::new(p).unwrap_or_else(|e| panic!("黑名单模式 {p:?} 编译失败: {e}")));
        }
        self
    }

    pub fn audit(mut self, audit: AuditLog) -> Self {
        self.audit = audit;
        self
    }

    /// 接上事件广播（TUI 用）。
    pub fn events(mut self, tx: tokio::sync::broadcast::Sender<crate::react::AgentEvent>) -> Self {
        self.events = Some(tx);
        self
    }

    pub fn build(self) -> ApprovalGateway {
        ApprovalGateway {
            inner: Arc::new(GatewayInner {
                whitelist: self.whitelist,
                never_allow: self.never_allow,
                approver: self.approver,
                audit: self.audit,
                session_allowed: Mutex::new(Vec::new()),
                session_allowed_tools: Mutex::new(HashSet::new()),
                events: self.events,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::Permission;
    use serde_json::json;

    fn gateway(approver: Box<dyn Approver>) -> ApprovalGateway {
        ApprovalGateway::builder(approver).build()
    }

    #[tokio::test]
    async fn edited_target_is_checked_before_approval_and_audited_once() {
        struct Edit;
        #[async_trait]
        impl Approver for Edit {
            async fn request(&self, _: &ApprovalRequest) -> Decision {
                Decision::Edit(json!({"command":"  BLOCKED test"}))
            }
        }
        let gateway = ApprovalGateway::builder(Box::new(Edit))
            .never_allow(&["blocked *"])
            .build();
        let decision = gateway
            .check(
                "shell",
                "original",
                Permission::Exec,
                json!({"command":"original"}),
            )
            .await;
        assert_eq!(decision, Decision::Deny);
        let entries = gateway.audit().entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].source, "never_list");
        assert_eq!(entries[0].target, "  BLOCKED test");
    }

    #[tokio::test]
    async fn never_allow_blocks_even_with_auto_approve() {
        let g = gateway(Box::new(AutoApprove));
        let d = g
            .check("shell", "rm -rf /important", Permission::Exec, json!({}))
            .await;
        assert_eq!(d, Decision::Deny);
        let entries = g.audit().entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].source, "never_list");
        assert_eq!(entries[0].decision, Decision::Deny);
    }

    #[tokio::test]
    async fn whitelist_auto_approves() {
        let g = ApprovalGateway::builder(Box::new(AutoDeny))
            .whitelist(&["workspace/**"])
            .build();
        let d = g
            .check(
                "write",
                "workspace/notes/a.md",
                Permission::Write,
                json!({}),
            )
            .await;
        assert_eq!(d, Decision::Approve);
        assert_eq!(g.audit().entries()[0].source, "whitelist");
        // 白名单外仍然拒绝
        let d = g
            .check("write", "outside/b.md", Permission::Write, json!({}))
            .await;
        assert_eq!(d, Decision::Deny);
    }

    #[tokio::test]
    async fn approver_is_asked_when_no_pattern_matches() {
        // AutoDeny 代表「用户拒绝」
        let g = gateway(Box::new(AutoDeny));
        let d = g
            .check("shell", "git status", Permission::Exec, json!({}))
            .await;
        assert_eq!(d, Decision::Deny);
        assert_eq!(g.audit().entries()[0].source, "user");
    }

    #[tokio::test]
    async fn never_allow_beats_whitelist() {
        let g = ApprovalGateway::builder(Box::new(AutoApprove))
            .whitelist(&["**"])
            .build();
        let d = g
            .check("shell", "rm -rf build", Permission::Exec, json!({}))
            .await;
        assert_eq!(d, Decision::Deny, "黑名单必须压过白名单");
    }

    #[tokio::test]
    async fn audit_records_every_decision() {
        let g = gateway(Box::new(AutoApprove));
        g.check("write", "a.md", Permission::Write, json!({"path":"a.md"}))
            .await;
        g.check("shell", "rm -rf x", Permission::Exec, json!({}))
            .await;
        let entries = g.audit().entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].source, "user");
        assert_eq!(entries[1].source, "never_list");
        assert!(entries[0].ts_ms > 0);
    }

    #[tokio::test]
    async fn glob_is_case_insensitive_and_crosses_separators() {
        let g = ApprovalGateway::builder(Box::new(AutoDeny))
            .whitelist(&["Notes/**"])
            .build();
        // 大小写不敏感 + * 跨目录
        assert_eq!(
            g.check("write", "notes/deep/a.md", Permission::Write, json!({}))
                .await,
            Decision::Approve
        );
    }

    #[tokio::test]
    async fn file_audit_writes_jsonl() {
        let dir = std::env::temp_dir().join(format!("jojo-audit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("audit.log");
        let audit = AuditLog::file(&path).unwrap();
        let g = ApprovalGateway::builder(Box::new(AutoApprove))
            .audit(audit)
            .build();
        g.check("write", "a.md", Permission::Write, json!({})).await;
        let text = std::fs::read_to_string(&path).unwrap();
        let line: AuditEntry = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(line.tool, "write");
        assert_eq!(line.decision, Decision::Approve);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn approve_session_remembers_tool_but_never_allow_still_blocks() {
        struct SessionThenDeny(std::sync::atomic::AtomicUsize);
        #[async_trait]
        impl Approver for SessionThenDeny {
            async fn request(&self, _req: &ApprovalRequest) -> Decision {
                let n = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if n == 0 {
                    Decision::ApproveSession
                } else {
                    Decision::Deny
                }
            }
        }

        let g = gateway(Box::new(SessionThenDeny(
            std::sync::atomic::AtomicUsize::new(0),
        )));
        // 第一次人工返回 ApproveSession
        let d1 = g
            .check("shell", "echo 1", Permission::Exec, json!({}))
            .await;
        assert_eq!(d1, Decision::ApproveSession);
        assert!(d1.is_approved());

        // 第二次同工具名自动放行（不再问 approver），source = "session"
        let d2 = g
            .check("shell", "echo 2", Permission::Exec, json!({}))
            .await;
        assert_eq!(d2, Decision::Approve);
        assert_eq!(g.audit().entries()[1].source, "session");

        // 其他工具未放行，仍然会问 approver 并被拒
        let d3 = g.check("write", "a.md", Permission::Write, json!({})).await;
        assert_eq!(d3, Decision::Deny);

        // 即使 shell 已会话放行，危险命令仍被 never_allow 硬拦
        let d4 = g
            .check("shell", "rm -rf /tmp/x", Permission::Exec, json!({}))
            .await;
        assert_eq!(d4, Decision::Deny);
        assert_eq!(g.audit().entries()[3].source, "never_list");
    }

    #[tokio::test]
    async fn force_prompt_bypasses_session_and_whitelist_for_secrets() {
        let g = ApprovalGateway::builder(Box::new(AutoDeny))
            .whitelist(&["**"])
            .build();
        g.allow_session_tool("shell");

        // 普通调用走 session 放行
        let normal = g
            .check("shell", "echo hi", Permission::Exec, json!({}))
            .await;
        assert_eq!(normal, Decision::Approve);

        // force_prompt = true（含 Secret 注入）绕过 session 与 whitelist，触发审批器（AutoDeny → Deny）
        let secret_call = g
            .check_with_options(
                "shell",
                "curl ... [注入敏感变量: site.oj.password]",
                Permission::Exec,
                json!({}),
                true,
            )
            .await;
        assert_eq!(secret_call, Decision::Deny);
        assert_eq!(g.audit().entries()[1].source, "user");

        // 黑名单依然优先硬拦
        let dangerous = g
            .check_with_options("shell", "rm -rf /tmp/a", Permission::Exec, json!({}), true)
            .await;
        assert_eq!(dangerous, Decision::Deny);
        assert_eq!(g.audit().entries()[2].source, "never_list");
    }
}
