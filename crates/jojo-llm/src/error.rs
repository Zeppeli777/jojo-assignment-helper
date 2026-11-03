//! 统一错误类型。重试决策见 [`LlmError::is_retryable`]。

use reqwest::StatusCode;

/// jojo-llm 全部失败模式。
#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    /// HTTP 传输层错误（连接失败、超时等）。
    #[error("HTTP 传输错误: {0}")]
    Http(#[from] reqwest::Error),

    /// 可重试的瞬时错误：429 / 5xx。重试耗尽后原样上抛。
    #[error("LLM 服务暂时不可用 HTTP {status}: {message}")]
    Retryable { status: u16, message: String },

    /// 不可重试的 API 错误：其余 4xx（鉴权失败、参数错误等）。
    #[error("LLM API 错误 HTTP {status}: {message}")]
    Api { status: u16, message: String },

    /// SSE 流错误：分片解析失败、流在 `[DONE]` 之前中断。
    #[error("SSE 流错误: {0}")]
    Stream(String),

    /// 请求/响应 JSON 解析失败。
    #[error("JSON 解析错误: {0}")]
    Json(#[from] serde_json::Error),

    /// 配置错误（如 api_key 缺失）。
    #[error("配置错误: {0}")]
    Config(String),
}

impl LlmError {
    /// 该错误是否值得重试。
    ///
    /// - [`LlmError::Retryable`]（429/5xx）：是；
    /// - [`LlmError::Http`]：连接失败 / 超时 / 请求未发出：是；
    /// - 其余（含 [`LlmError::Api`]、[`LlmError::Stream`]）：否。
    ///   流一旦开始，中断直接报错上抛（PLAN.md M0-4）。
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Retryable { .. } => true,
            Self::Http(e) => e.is_timeout() || e.is_connect() || e.is_request(),
            _ => false,
        }
    }

    /// 从 HTTP 状态码与响应体构造 API 错误（调用方负责读 body）。
    pub fn from_status(status: StatusCode, message: String) -> Self {
        let code = status.as_u16();
        if code == 429 || code >= 500 {
            Self::Retryable {
                status: code,
                message,
            }
        } else {
            Self::Api {
                status: code,
                message,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_429_is_retryable() {
        let e = LlmError::from_status(StatusCode::TOO_MANY_REQUESTS, "slow down".into());
        assert!(e.is_retryable());
        assert!(matches!(e, LlmError::Retryable { status: 429, .. }));
    }

    #[test]
    fn status_500_is_retryable() {
        assert!(
            LlmError::from_status(StatusCode::INTERNAL_SERVER_ERROR, String::new()).is_retryable()
        );
    }

    #[test]
    fn status_401_is_not_retryable() {
        let e = LlmError::from_status(StatusCode::UNAUTHORIZED, "bad key".into());
        assert!(!e.is_retryable());
        assert!(matches!(e, LlmError::Api { status: 401, .. }));
    }

    #[test]
    fn stream_error_is_not_retryable() {
        assert!(!LlmError::Stream("断流".into()).is_retryable());
        assert!(!LlmError::Config("no key".into()).is_retryable());
    }
}
