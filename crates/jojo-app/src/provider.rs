//! Provider 装配：CLI / TUI / GUI 共用同一份构造逻辑。
//!
//! 支持 `mock`（离线）、`magpie`、`openai`（兼容端点）及 `anthropic`（原生 Messages）。

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use jojo_llm::{AnthropicProvider, MockProvider, OpenAiProvider, Provider};

use crate::Config;

/// 判断是否本机/局域网环回地址（本地网关通常无需 API key）。
pub fn is_local_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.contains("://127.0.0.1") || lower.contains("://localhost") || lower.contains("://[::1]")
}

/// 按配置构造 provider。
///
/// `mock_chunk_delay_ms` 只对 mock 后端生效（CLI 打字机效果），GUI/TUI 传 0。
pub fn build_provider(cfg: &Config, mock_chunk_delay_ms: u64) -> Result<Arc<dyn Provider>> {
    match cfg.provider_name() {
        "mock" => {
            let mock =
                MockProvider::new("mock").chunk_delay(Duration::from_millis(mock_chunk_delay_ms));
            Ok(Arc::new(mock))
        }
        "magpie" | "openai" => {
            let base_url = cfg.base_url_or_default();
            let api_key = match cfg.api_key.clone().filter(|k| !k.is_empty()) {
                Some(k) => k,
                None if cfg.provider_name() == "magpie" || is_local_url(&base_url) => String::new(),
                None => bail!(
                    "openai 后端需要 API key：设置环境变量 JOJO_API_KEY，或在 jojo.toml 中配置 api_key"
                ),
            };
            let provider = OpenAiProvider::builder(api_key)
                .base_url(base_url)
                .default_model(cfg.model_or_default())
                .build()?;
            Ok(Arc::new(provider))
        }
        "anthropic" => {
            let Some(key) = cfg.api_key.as_deref().filter(|s| !s.trim().is_empty()) else {
                bail!("anthropic 后端需要 API key，请设置 JOJO_API_KEY");
            };
            Ok(Arc::new(
                AnthropicProvider::builder(key)
                    .base_url(cfg.base_url_or_default())
                    .default_model(cfg.model_or_default())
                    .build()?,
            ))
        }
        other => bail!("未知 provider：{other:?}（可选：mock | magpie | openai | anthropic）"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_provider_by_default() {
        let cfg = Config::default();
        let p = build_provider(&cfg, 0).unwrap();
        assert_eq!(p.name(), "mock");
    }

    #[test]
    fn magpie_preset_and_local_openai_need_no_key() {
        let magpie = Config {
            provider: Some("magpie".into()),
            ..Default::default()
        };
        assert_eq!(build_provider(&magpie, 0).unwrap().name(), "openai");

        let local = Config {
            base_url: Some("http://localhost:3425/v1".into()),
            ..Default::default()
        };
        assert_eq!(build_provider(&local, 0).unwrap().name(), "openai");
    }

    #[test]
    fn openai_without_key_is_error() {
        let cfg = Config {
            provider: Some("openai".into()),
            ..Default::default()
        };
        let err = match build_provider(&cfg, 0) {
            Err(e) => e,
            Ok(_) => panic!("缺 key 应报错"),
        };
        assert!(err.to_string().contains("API key"), "实际 {err}");
    }

    #[test]
    fn unknown_provider_is_error() {
        let cfg = Config {
            provider: Some("bogus".into()),
            ..Default::default()
        };
        let err = match build_provider(&cfg, 0) {
            Err(e) => e,
            Ok(_) => panic!("未知 provider 应报错"),
        };
        assert!(err.to_string().contains("未知 provider"), "实际 {err}");
    }

    #[test]
    fn anthropic_requires_an_explicit_provider_and_key() {
        let mut cfg = Config {
            provider: Some("anthropic".into()),
            ..Default::default()
        };
        assert_eq!(cfg.base_url_or_default(), "https://api.anthropic.com/v1");
        assert!(cfg.model_or_default().starts_with("claude-"));
        for (key, valid) in [(None, false), (Some("  "), false), (Some("test-key"), true)] {
            cfg.api_key = key.map(String::from);
            let result = build_provider(&cfg, 0);
            assert_eq!(result.is_ok(), valid);
            if let Ok(provider) = result {
                assert_eq!(provider.name(), "anthropic");
            }
        }
    }
}
