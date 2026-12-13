//! jojo 二进制入口。
//!
//! 命令定义与各子命令实现位于 [`cli`] 模块。

mod cli;

use anyhow::Result;

#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();
    cli::dispatch().await
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    // RUST_LOG 未设置时默认 info：重试/请求概况可见；debug 可看请求细节
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();
}
