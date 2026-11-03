//! TUI 审批器：把审批请求转给 UI 弹窗，等用户按键决定。
//!
//! UI 不在场（任务已退出/通道断）时默认拒绝——安全默认。

use async_trait::async_trait;
use jojo_kernel::approval::{ApprovalRequest, Approver, Decision};
use tokio::sync::oneshot;

/// 接进 TUI 事件循环的审批器。
#[derive(Debug, Clone)]
pub struct TuiApprover {
    tx: tokio::sync::mpsc::UnboundedSender<(ApprovalRequest, oneshot::Sender<Decision>)>,
}

impl TuiApprover {
    pub fn new(
        tx: tokio::sync::mpsc::UnboundedSender<(ApprovalRequest, oneshot::Sender<Decision>)>,
    ) -> Self {
        Self { tx }
    }
}

#[async_trait]
impl Approver for TuiApprover {
    async fn request(&self, req: &ApprovalRequest) -> Decision {
        let (tx, rx) = oneshot::channel();
        if self.tx.send((req.clone(), tx)).is_err() {
            tracing::warn!("TUI 审批通道已关闭，默认拒绝");
            return Decision::Deny;
        }
        // 用户一直不决定就一直等；TUI 退出时通道 drop → rx 报错 → 拒绝
        rx.await.unwrap_or(Decision::Deny)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request() -> ApprovalRequest {
        ApprovalRequest {
            tool: "write".into(),
            target: "a.md".into(),
            permission: jojo_kernel::Permission::Write,
            args: json!({"path": "a.md"}),
        }
    }

    #[tokio::test]
    async fn forwards_request_and_returns_decision() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let approver = TuiApprover::new(tx);
        let req = request();

        let handle = tokio::spawn(async move { approver.request(&req).await });
        let (got_req, resp) = rx.recv().await.unwrap();
        assert_eq!(got_req.tool, "write");
        resp.send(Decision::Approve).unwrap();
        assert_eq!(handle.await.unwrap(), Decision::Approve);
    }

    #[tokio::test]
    async fn closed_channel_denies() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        drop(rx); // UI 不在场
        let approver = TuiApprover::new(tx);
        assert_eq!(approver.request(&request()).await, Decision::Deny);
    }

    #[tokio::test]
    async fn dropped_responder_denies() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let approver = TuiApprover::new(tx);
        let handle = tokio::spawn(async move { approver.request(&request()).await });
        let (_req, resp) = rx.recv().await.unwrap();
        drop(resp); // UI 崩了
        assert_eq!(handle.await.unwrap(), Decision::Deny);
    }
}
