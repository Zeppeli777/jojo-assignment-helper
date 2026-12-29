//! CLI 共用交互式审批器（`y/a/n/e`）。

use std::io::{BufRead, Write};

use async_trait::async_trait;
use jojo_kernel::approval::{ApprovalRequest, Approver, Decision};

/// CLI 审批器：stdin 上问 y/a/n/e。
pub struct CliApprover;

#[async_trait]
impl Approver for CliApprover {
    async fn request(&self, req: &ApprovalRequest) -> Decision {
        println!();
        println!("┌─ 审批请求 ─────────────────────────────");
        println!("│ 工具:   {}（{}）", req.tool, req.permission.as_str());
        println!("│ 目标:   {}", req.target);
        println!("│ 参数:   {}", req.args);
        println!("└────────────────────────────────────────");
        print!("批准？[y] 批准 / [a] 本次会话放行此类工具 / [n] 拒绝 / [e] 编辑参数 > ");
        std::io::stdout().flush().ok();

        let stdin = std::io::stdin();
        loop {
            let mut line = String::new();
            if stdin.lock().read_line(&mut line).unwrap_or(0) == 0 {
                return Decision::Deny; // EOF：安全默认
            }
            match line.trim() {
                "y" | "Y" => return Decision::Approve,
                "a" | "A" => return Decision::ApproveSession,
                "n" | "N" => return Decision::Deny,
                "e" | "E" => {
                    print!("请输入新的参数 JSON > ");
                    std::io::stdout().flush().ok();
                    let mut edited = String::new();
                    if stdin.lock().read_line(&mut edited).unwrap_or(0) == 0 {
                        return Decision::Deny;
                    }
                    match serde_json::from_str(edited.trim()) {
                        Ok(value) => return Decision::Edit(value),
                        Err(e) => {
                            eprintln!("JSON 解析失败：{e}，请重试（y/a/n/e）");
                            continue;
                        }
                    }
                }
                _ => {
                    print!("请输入 y / a / n / e > ");
                    std::io::stdout().flush().ok();
                }
            }
        }
    }
}
