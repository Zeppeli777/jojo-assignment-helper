//! 重试策略：429/5xx 指数退避（PLAN.md M0-4）。
//!
//! 只覆盖「拿到 HTTP 响应之前」的阶段；流一旦开始，中断直接报错上抛，
//! 不做流内重试（由 [`crate::LlmError::is_retryable`] 把关）。

use std::future::Future;
use std::time::Duration;

use tracing::warn;

use crate::LlmError;

/// 指数退避重试策略。
///
/// 退避序列：`base_delay * 2^attempt`，上限 `max_delay`；不引入随机抖动，
/// 保证测试确定性。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryPolicy {
    /// 最大重试次数（不含首次请求）。
    pub max_retries: u32,
    /// 基础退避时长。
    pub base_delay: Duration,
    /// 单次退避上限。
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 3,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(8),
        }
    }
}

impl RetryPolicy {
    /// 无重试策略（测试或明确不需要重试时用）。
    pub fn none() -> Self {
        Self {
            max_retries: 0,
            base_delay: Duration::ZERO,
            max_delay: Duration::ZERO,
        }
    }

    /// 第 `attempt` 次重试前的退避时长（attempt 从 0 开始）。
    pub fn delay_for(&self, attempt: u32) -> Duration {
        self.base_delay
            .saturating_mul(2u32.saturating_pow(attempt))
            .min(self.max_delay)
    }

    /// 执行操作，失败且可重试时按策略退避后重试。
    pub async fn call<T, F, Fut>(&self, mut op: F) -> Result<T, LlmError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, LlmError>>,
    {
        let mut attempt: u32 = 0;
        loop {
            match op().await {
                Ok(value) => return Ok(value),
                Err(e) if e.is_retryable() && attempt < self.max_retries => {
                    let delay = self.delay_for(attempt);
                    warn!(attempt, ?delay, error = %e, "请求失败，退避重试");
                    tokio::time::sleep(delay).await;
                    attempt += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn delay_grows_exponentially_and_caps() {
        let p = RetryPolicy::default();
        assert_eq!(p.delay_for(0), Duration::from_millis(500));
        assert_eq!(p.delay_for(1), Duration::from_millis(1000));
        assert_eq!(p.delay_for(2), Duration::from_millis(2000));
        assert_eq!(p.delay_for(3), Duration::from_millis(4000));
        // 上限 8s
        assert_eq!(p.delay_for(10), Duration::from_secs(8));
    }

    #[tokio::test]
    async fn succeeds_without_retry() {
        let p = RetryPolicy::none();
        let calls = AtomicU32::new(0);
        let out = p
            .call(|| {
                calls.fetch_add(1, Ordering::SeqCst);
                async { Ok::<_, LlmError>(42) }
            })
            .await
            .unwrap();
        assert_eq!(out, 42);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn retries_retryable_then_succeeds() {
        let p = RetryPolicy {
            max_retries: 3,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(2),
        };
        let calls = AtomicU32::new(0);
        let out = p
            .call(|| {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n < 2 {
                        Err(LlmError::Retryable {
                            status: 429,
                            message: "slow".into(),
                        })
                    } else {
                        Ok::<_, LlmError>("done")
                    }
                }
            })
            .await
            .unwrap();
        assert_eq!(out, "done");
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn gives_up_after_max_retries() {
        let p = RetryPolicy {
            max_retries: 2,
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(2),
        };
        let calls = AtomicU32::new(0);
        let err = p
            .call(|| {
                calls.fetch_add(1, Ordering::SeqCst);
                async {
                    Err::<(), _>(LlmError::Retryable {
                        status: 500,
                        message: "boom".into(),
                    })
                }
            })
            .await
            .unwrap_err();
        assert!(matches!(err, LlmError::Retryable { status: 500, .. }));
        // 首次 + 2 次重试
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn does_not_retry_permanent_errors() {
        let p = RetryPolicy::none();
        let calls = AtomicU32::new(0);
        let err = p
            .call(|| {
                calls.fetch_add(1, Ordering::SeqCst);
                async {
                    Err::<(), _>(LlmError::Api {
                        status: 401,
                        message: "bad key".into(),
                    })
                }
            })
            .await
            .unwrap_err();
        assert!(matches!(err, LlmError::Api { status: 401, .. }));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
