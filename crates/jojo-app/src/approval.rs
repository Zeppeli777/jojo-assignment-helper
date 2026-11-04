//! 审批通道：把 `Approver` 变成「前端收请求 → 用户决定 → 回传」的通用桥。
//!
//! TUI 与 GUI 结构相同（一个事件 + 一个 oneshot 回执），只有 UI 长相不同：
//! - 前端拿到 [`ApprovalPrompt`] 弹窗；
//! - 用户按键后 `reply.send(decision)`；
//! - 通道断开（前端退出）时默认**拒绝**——安全默认。

use async_trait::async_trait;
use jojo_kernel::approval::{ApprovalRequest, Approver, Decision};
use tokio::sync::{mpsc, oneshot};

/// 一条待审批请求 + 回执通道。
pub struct ApprovalPrompt {
    pub request: ApprovalRequest,
    pub reply: oneshot::Sender<Decision>,
}

impl std::fmt::Debug for ApprovalPrompt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApprovalPrompt")
            .field("request", &self.request)
            .finish_non_exhaustive()
    }
}

/// 通道式审批器（TUI / GUI 共用）。
#[derive(Debug, Clone)]
pub struct ChannelApprover {
    tx: mpsc::UnboundedSender<ApprovalPrompt>,
}

impl ChannelApprover {
    pub fn new(tx: mpsc::UnboundedSender<ApprovalPrompt>) -> Self {
        Self { tx }
    }

    /// 建立一条审批通道：返回（审批器, 请求接收端）。
    pub fn channel() -> (Self, mpsc::UnboundedReceiver<ApprovalPrompt>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Self::new(tx), rx)
    }
}

#[async_trait]
impl Approver for ChannelApprover {
    async fn request(&self, req: &ApprovalRequest) -> Decision {
        let (reply, rx) = oneshot::channel();
        if self
            .tx
            .send(ApprovalPrompt {
                request: req.clone(),
                reply,
            })
            .is_err()
        {
            tracing::warn!("审批通道已关闭，默认拒绝");
            return Decision::Deny;
        }
        // 用户不决定就一直等；前端退出 → 通道 drop → 拒绝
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
    async fn forwards_and_returns_decision() {
        let (approver, mut rx) = ChannelApprover::channel();
        let req = request();
        let handle = tokio::spawn(async move { approver.request(&req).await });
        let prompt = rx.recv().await.unwrap();
        assert_eq!(prompt.request.tool, "write");
        prompt.reply.send(Decision::Approve).unwrap();
        assert_eq!(handle.await.unwrap(), Decision::Approve);
    }

    #[tokio::test]
    async fn closed_channel_denies() {
        let (approver, rx) = ChannelApprover::channel();
        drop(rx);
        assert_eq!(approver.request(&request()).await, Decision::Deny);
    }

    #[tokio::test]
    async fn dropped_reply_denies() {
        let (approver, mut rx) = ChannelApprover::channel();
        let req = request();
        let handle = tokio::spawn(async move { approver.request(&req).await });
        let prompt = rx.recv().await.unwrap();
        drop(prompt); // 前端崩了/窗体关闭
        assert_eq!(handle.await.unwrap(), Decision::Deny);
    }

    #[tokio::test]
    async fn edited_decision_passes_through() {
        let (approver, mut rx) = ChannelApprover::channel();
        let req = request();
        let handle = tokio::spawn(async move { approver.request(&req).await });
        let prompt = rx.recv().await.unwrap();
        prompt
            .reply
            .send(Decision::Edit(json!({"path": "b.md"})))
            .unwrap();
        match handle.await.unwrap() {
            Decision::Edit(v) => assert_eq!(v["path"], "b.md"),
            other => panic!("应得到 Edit，实际 {other:?}"),
        }
    }
}
