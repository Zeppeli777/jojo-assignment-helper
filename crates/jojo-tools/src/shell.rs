//! shell：执行 shell 命令（PLAN.md M1-4）。
//!
//! - Git Bash / PowerShell 双实现，配置切换，**默认 Git Bash**（S3）；
//! - 输出按 UTF-8 读取、工具层转码（PowerShell 5.1 管道是 UTF-16LE，见
//!   [`crate::util::decode_shell_output`]）；
//! - 超时 kill（`kill_on_drop` + `timeout` 双保险），输出截断；
//! - 设 `NO_COLOR=1`/`TERM=dumb` 抑制 ANSI 转义。

use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use jojo_kernel::tool::{Ctx, Permission, Tool, ToolError, ToolOutput, schema_for};
use serde::Deserialize;

use crate::util::{decode_shell_output, truncate_head_tail};

/// shell 后端实现。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShellBackend {
    /// Git Bash（`bash -c`，Windows 上默认，S3）。
    #[default]
    GitBash,
    /// Windows PowerShell（`powershell -NoProfile -Command`）。
    PowerShell,
}

impl ShellBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::GitBash => "git-bash",
            Self::PowerShell => "powershell",
        }
    }

    /// 从字符串解析（配置/CLI 用）。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "git-bash" | "gitbash" | "bash" => Some(Self::GitBash),
            "powershell" | "pwsh" | "ps" => Some(Self::PowerShell),
            _ => None,
        }
    }
}

/// shell 工具。
#[derive(Debug, Clone)]
pub struct ShellTool {
    backend: ShellBackend,
    default_timeout: Duration,
    max_output_chars: usize,
}

impl Default for ShellTool {
    fn default() -> Self {
        Self::new(ShellBackend::default())
    }
}

impl ShellTool {
    pub fn new(backend: ShellBackend) -> Self {
        Self {
            backend,
            default_timeout: Duration::from_secs(120),
            max_output_chars: 8_000,
        }
    }

    pub fn git_bash() -> Self {
        Self::new(ShellBackend::GitBash)
    }

    pub fn powershell() -> Self {
        Self::new(ShellBackend::PowerShell)
    }

    pub fn backend(&self) -> ShellBackend {
        self.backend
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.default_timeout = timeout;
        self
    }

    pub fn with_max_output(mut self, chars: usize) -> Self {
        self.max_output_chars = chars.max(1);
        self
    }

    fn build_command(&self, command: &str) -> tokio::process::Command {
        let mut cmd = match self.backend {
            ShellBackend::GitBash => {
                let mut c = tokio::process::Command::new(resolve_git_bash());
                c.arg("-c").arg(command);
                c
            }
            ShellBackend::PowerShell => {
                let mut c = tokio::process::Command::new("powershell");
                c.args(["-NoProfile", "-Command", command]);
                c
            }
        };
        cmd.env("NO_COLOR", "1")
            .env("TERM", "dumb")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd
    }
}

/// 定位 Git Bash 可执行文件：优先避开 Windows `System32\bash.exe`（WSL 桩，会打代理警告）。
#[cfg(windows)]
pub fn resolve_git_bash() -> std::path::PathBuf {
    if let Some(p) = std::env::var_os("JOJO_GIT_BASH")
        && !p.is_empty()
    {
        let pb = std::path::PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    let mut candidates = vec![
        std::path::PathBuf::from(r"C:\Program Files\Git\bin\bash.exe"),
        std::path::PathBuf::from(r"C:\Program Files\Git\usr\bin\bash.exe"),
        std::path::PathBuf::from(r"C:\Program Files (x86)\Git\bin\bash.exe"),
    ];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(std::path::PathBuf::from(local).join(r"Programs\Git\bin\bash.exe"));
    }
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .unwrap_or_else(|| std::path::PathBuf::from("bash"))
}

#[cfg(not(windows))]
pub fn resolve_git_bash() -> std::path::PathBuf {
    std::path::PathBuf::from("bash")
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ShellArgs {
    /// 要执行的命令（按当前后端语义执行）。
    pub command: String,
    /// 超时毫秒数（默认 120000）。
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[async_trait]
impl Tool for ShellTool {
    fn name(&self) -> &str {
        "shell"
    }

    fn description(&self) -> &str {
        "在工作区根目录执行 shell 命令（已位于工作区，无需 cd；Windows 路径请加引号或用正斜杠）；stdout/stderr 合并返回"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        schema_for::<ShellArgs>()
    }

    fn permission(&self) -> Permission {
        Permission::Exec
    }

    fn approval_target(&self, args: &serde_json::Value) -> Option<String> {
        args.get("command")
            .and_then(|v| v.as_str())
            .map(String::from)
    }

    async fn run(&self, ctx: &Ctx, args: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let args: ShellArgs = serde_json::from_value(args)
            .map_err(|e| ToolError::InvalidArgs(format!("shell 参数错误: {e}")))?;
        if args.command.trim().is_empty() {
            return Err(ToolError::InvalidArgs("command 不能为空".into()));
        }
        let timeout = Duration::from_millis(
            args.timeout_ms
                .unwrap_or(self.default_timeout.as_millis() as u64),
        );

        let mut cmd = self.build_command(&args.command);
        cmd.current_dir(&ctx.workspace_root);
        let child = cmd.spawn().map_err(|e| {
            ToolError::Execution(format!("启动 shell 失败（{}）：{e}", self.backend.as_str()))
        })?;

        // kill_on_drop(true) 保证超时 future 被 drop 时子进程被杀
        let output = tokio::time::timeout(timeout, child.wait_with_output())
            .await
            .map_err(|_| ToolError::Timeout)?
            .map_err(|e| ToolError::Execution(format!("等待命令结束失败: {e}")))?;

        let stdout = decode_shell_output(&output.stdout);
        let stderr = decode_shell_output(&output.stderr);
        let code = output.status.code().unwrap_or(-1);

        let mut text = String::new();
        if !stdout.trim().is_empty() {
            text.push_str(stdout.trim_end());
        }
        if !stderr.trim().is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(stderr.trim_end());
        }
        let text = truncate_head_tail(&text, self.max_output_chars);

        if code == 0 {
            Ok(ToolOutput::text(if text.is_empty() {
                "（命令无输出）".to_string()
            } else {
                text
            }))
        } else {
            Ok(ToolOutput::error(format!("退出码 {code}\n{text}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> (tempfile::TempDir, Ctx) {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(dir.path());
        (dir, ctx)
    }

    /// CI 的 ubuntu runner 上 bash 一定在；windows 上 Git Bash 随 git 安装。
    /// 没有 bash 的环境跳过（不视为失败）。
    fn has_bash() -> bool {
        std::process::Command::new(resolve_git_bash())
            .arg("-c")
            .arg("exit 0")
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[tokio::test]
    async fn echo_stdout() {
        if !has_bash() {
            eprintln!("跳过：环境无 bash");
            return;
        }
        let (_dir, ctx) = ctx();
        let out = ShellTool::git_bash()
            .run(&ctx, serde_json::json!({"command": "echo hello-jojo"}))
            .await
            .unwrap();
        assert!(!out.is_error);
        // 本机 WSL interop 会在 stderr 打代理警告（环境噪音，工具合并 stderr 是设计行为），
        // 因此断言 stdout 出现在结果里而非全等
        assert!(
            out.content.contains("hello-jojo"),
            "实际输出: {:?}",
            out.content
        );
    }

    #[tokio::test]
    async fn utf8_output_is_preserved() {
        if !has_bash() {
            return;
        }
        let (_dir, ctx) = ctx();
        let out = ShellTool::git_bash()
            .run(&ctx, serde_json::json!({"command": "echo 中文输出"}))
            .await
            .unwrap();
        assert!(
            out.content.contains("中文输出"),
            "实际输出: {:?}",
            out.content
        );
    }

    #[tokio::test]
    async fn nonzero_exit_is_error_output() {
        if !has_bash() {
            return;
        }
        let (_dir, ctx) = ctx();
        let out = ShellTool::git_bash()
            .run(
                &ctx,
                serde_json::json!({"command": "echo oops >&2; exit 3"}),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        assert!(out.content.contains("退出码 3"));
        assert!(out.content.contains("oops"));
    }

    #[tokio::test]
    async fn runs_in_workspace_dir() {
        if !has_bash() {
            return;
        }
        let (dir, ctx) = ctx();
        let out = ShellTool::git_bash()
            .run(&ctx, serde_json::json!({"command": "pwd"}))
            .await
            .unwrap();
        // pwd 输出应与 workspace 根一致（Git Bash 下可能是 /c/... 形式，比较末段）
        let expected = dir.path().file_name().unwrap().to_str().unwrap();
        assert!(
            out.content.contains(expected),
            "pwd={} 应包含 {:?}",
            out.content,
            expected
        );
    }

    #[tokio::test]
    async fn timeout_kills_long_command() {
        if !has_bash() {
            return;
        }
        let (_dir, ctx) = ctx();
        let out = ShellTool::git_bash()
            .run(
                &ctx,
                serde_json::json!({"command": "sleep 5", "timeout_ms": 200}),
            )
            .await;
        assert!(matches!(out, Err(ToolError::Timeout)));
    }

    #[tokio::test]
    async fn empty_command_is_invalid_args() {
        let (_dir, ctx) = ctx();
        let out = ShellTool::git_bash()
            .run(&ctx, serde_json::json!({"command": "  "}))
            .await;
        assert!(matches!(out, Err(ToolError::InvalidArgs(_))));
    }

    #[tokio::test]
    async fn output_is_truncated() {
        if !has_bash() {
            return;
        }
        let (_dir, ctx) = ctx();
        let out = ShellTool::git_bash()
            .with_max_output(20)
            .run(&ctx, serde_json::json!({"command": "seq 1 100"}))
            .await
            .unwrap();
        assert!(out.content.contains("省略"), "实际: {}", out.content);
    }

    #[test]
    fn backend_parsing() {
        assert_eq!(ShellBackend::parse("git-bash"), Some(ShellBackend::GitBash));
        assert_eq!(ShellBackend::parse("bash"), Some(ShellBackend::GitBash));
        assert_eq!(
            ShellBackend::parse("PowerShell"),
            Some(ShellBackend::PowerShell)
        );
        assert_eq!(ShellBackend::parse("nonsense"), None);
        assert_eq!(ShellBackend::default(), ShellBackend::GitBash);
    }
}
