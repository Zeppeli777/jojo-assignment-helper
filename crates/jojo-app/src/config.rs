//! 配置解析：CLI 参数 > 环境变量（`JOJO_*`）> `jojo.toml` 配置文件 > 内置默认值（PLAN.md M0-5）。
//!
//! 前端共享：CLI / TUI / GUI 都从这里取配置，装配逻辑只写一份。
//!
//! 配置文件查找顺序：`$JOJO_CONFIG` 指向的文件 → 当前目录 `./jojo.toml`。
//! 文件不存在不是错误（全部走默认值 + 环境变量）。
//!
//! 环境变量：
//! - `JOJO_PROVIDER`：mock | openai
//! - `JOJO_API_KEY`：API key（也可写在配置文件里，但不推荐）
//! - `JOJO_BASE_URL`：OpenAI 兼容端点，如 `https://api.deepseek.com/v1`
//! - `JOJO_MODEL`：模型名
//! - `JOJO_SYSTEM`：system prompt

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// `jojo.toml` 文件结构（所有字段可选）。
#[derive(Debug, Default, Deserialize)]
pub struct FileConfig {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub system: Option<String>,
    /// shell 工具后端：git-bash（默认）| powershell（S3）。
    pub shell_backend: Option<String>,
    /// 自定义 workflow YAML 路径（缺省用内置默认流水线）。
    pub workflow: Option<String>,
    /// 生成声明（Q5：默认关）。
    #[serde(default)]
    pub disclaimer: Option<bool>,
    /// 费曼追问上限（S4：默认 5，0 = 不限）。
    #[serde(default)]
    pub max_followups: Option<usize>,
}

/// 解析后的最终配置（CLI 覆盖在此之前已经叠加）。
#[derive(Debug, Default, Clone)]
pub struct Config {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub system: Option<String>,
    pub shell_backend: Option<String>,
    pub workflow: Option<String>,
    pub disclaimer: Option<bool>,
    pub max_followups: Option<usize>,
}

/// 配置文件路径：`$JOJO_CONFIG` > `./jojo.toml`。
pub fn default_config_path() -> PathBuf {
    match std::env::var_os("JOJO_CONFIG") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => PathBuf::from("jojo.toml"),
    }
}

impl Config {
    /// 从默认路径加载配置（环境变量叠加）。
    pub fn load() -> Self {
        Self::load_from(&default_config_path())
    }

    /// 从指定路径加载配置（环境变量叠加）。
    pub fn load_from(path: &Path) -> Self {
        let file = match std::fs::read_to_string(path) {
            Ok(text) => match toml::from_str::<FileConfig>(&text) {
                Ok(cfg) => Some(cfg),
                Err(e) => {
                    eprintln!("警告：解析 {} 失败：{e}", path.display());
                    None
                }
            },
            Err(_) => None, // 文件不存在：正常，走默认值
        };
        Self::merge(file)
    }

    /// 文件配置 + 环境变量叠加（环境变量优先；空值视为未设置）。
    fn merge(file: Option<FileConfig>) -> Self {
        Self::merge_with(file, |key| std::env::var(key).ok())
    }

    /// 同 [`Self::merge`]，但环境变量来源可注入（测试用，避免受真实环境影响）。
    pub(crate) fn merge_with(
        file: Option<FileConfig>,
        env: impl Fn(&str) -> Option<String>,
    ) -> Self {
        let file = file.unwrap_or_default();
        let env = |key: &str| env(key).filter(|v| !v.is_empty());
        // 布尔环境变量："1"/"true"/"yes" 为真
        let env_bool = |key: &str| {
            env(key).and_then(|v| match v.trim().to_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => Some(true),
                "0" | "false" | "no" | "off" => Some(false),
                _ => None,
            })
        };
        Config {
            provider: env("JOJO_PROVIDER").or(file.provider),
            model: env("JOJO_MODEL").or(file.model),
            base_url: env("JOJO_BASE_URL").or(file.base_url),
            api_key: env("JOJO_API_KEY").or(file.api_key),
            system: env("JOJO_SYSTEM").or(file.system),
            shell_backend: env("JOJO_SHELL_BACKEND").or(file.shell_backend),
            workflow: env("JOJO_WORKFLOW").or(file.workflow),
            disclaimer: env_bool("JOJO_DISCLAIMER").or(file.disclaimer),
            max_followups: env("JOJO_MASTERY_MAX_FOLLOWUPS")
                .and_then(|v| v.parse().ok())
                .or(file.max_followups),
        }
    }

    /// provider 名称（默认 mock：无 key 也可离线演示）。
    pub fn provider_name(&self) -> &str {
        self.provider.as_deref().unwrap_or("mock")
    }

    /// openai 后端的模型名（默认 gpt-4o-mini）。
    pub fn model_or_default(&self) -> String {
        self.model
            .clone()
            .unwrap_or_else(|| "gpt-4o-mini".to_string())
    }

    /// 自定义 workflow YAML 路径（缺省用内置默认流水线）。
    pub fn workflow_path(&self) -> Option<&str> {
        self.workflow.as_deref()
    }

    /// 生成声明开关（Q5：默认关）。
    pub fn disclaimer(&self) -> bool {
        self.disclaimer.unwrap_or(false)
    }

    /// 费曼追问上限（S4：默认 5，0 = 不限）。
    pub fn mastery_max_followups(&self) -> Option<usize> {
        self.max_followups
    }

    /// shell 工具后端（默认 Git Bash，S3）；无法识别的值回退默认。
    pub fn shell_backend(&self) -> jojo_tools::ShellBackend {
        self.shell_backend
            .as_deref()
            .and_then(jojo_tools::ShellBackend::parse)
            .unwrap_or_default()
    }

    /// openai 后端的 base_url（默认 OpenAI 官方）。
    pub fn base_url_or_default(&self) -> String {
        self.base_url
            .clone()
            .unwrap_or_else(|| "https://api.openai.com/v1".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 注入式环境变量查找器（测试用，避免受真实环境污染）。
    fn fake_env<'a>(vars: &'a [(&str, &str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            vars.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn defaults_when_nothing_set() {
        let cfg = Config::merge_with(None, fake_env(&[]));
        assert_eq!(cfg.provider_name(), "mock");
        assert_eq!(cfg.model_or_default(), "gpt-4o-mini");
        assert_eq!(cfg.base_url_or_default(), "https://api.openai.com/v1");
    }

    #[test]
    fn env_overrides_file() {
        let file = FileConfig {
            provider: Some("mock".into()),
            model: Some("file-model".into()),
            ..Default::default()
        };
        let cfg = Config::merge_with(
            Some(file),
            fake_env(&[("JOJO_PROVIDER", "openai"), ("JOJO_API_KEY", "sk-test")]),
        );
        assert_eq!(cfg.provider_name(), "openai");
        assert_eq!(cfg.api_key.as_deref(), Some("sk-test"));
        // 文件里的值在环境变量缺席时保留
        assert_eq!(cfg.model_or_default(), "file-model");
    }

    #[test]
    fn shell_backend_config_and_fallback() {
        let file = FileConfig {
            shell_backend: Some("powershell".into()),
            ..Default::default()
        };
        let cfg = Config::merge_with(Some(file), fake_env(&[]));
        assert_eq!(cfg.shell_backend(), jojo_tools::ShellBackend::PowerShell);

        // 无法识别的值回退默认（Git Bash，S3）
        let file = FileConfig {
            shell_backend: Some("nonsense".into()),
            ..Default::default()
        };
        let cfg = Config::merge_with(Some(file), fake_env(&[]));
        assert_eq!(cfg.shell_backend(), jojo_tools::ShellBackend::GitBash);

        // 未配置 → 默认
        let cfg = Config::merge_with(None, fake_env(&[]));
        assert_eq!(cfg.shell_backend(), jojo_tools::ShellBackend::GitBash);

        // 环境变量覆盖文件
        let file = FileConfig {
            shell_backend: Some("powershell".into()),
            ..Default::default()
        };
        let cfg = Config::merge_with(Some(file), fake_env(&[("JOJO_SHELL_BACKEND", "bash")]));
        assert_eq!(cfg.shell_backend(), jojo_tools::ShellBackend::GitBash);
    }

    #[test]
    fn empty_env_values_are_ignored() {
        let file = FileConfig {
            model: Some("from-file".into()),
            ..Default::default()
        };
        let cfg = Config::merge_with(Some(file), fake_env(&[("JOJO_MODEL", "")]));
        assert_eq!(cfg.model_or_default(), "from-file");
    }

    #[test]
    fn file_values_are_picked_up() {
        let dir = std::env::temp_dir().join(format!("jojo-cfg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("jojo.toml");
        std::fs::write(
            &path,
            r#"
provider = "openai"
model = "deepseek-chat"
base_url = "https://api.deepseek.com/v1"
system = "你是助教"
"#,
        )
        .unwrap();

        let cfg = Config::load_from(&path);
        assert_eq!(cfg.provider_name(), "openai");
        assert_eq!(cfg.model_or_default(), "deepseek-chat");
        assert_eq!(cfg.base_url_or_default(), "https://api.deepseek.com/v1");
        assert_eq!(cfg.system.as_deref(), Some("你是助教"));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn malformed_file_does_not_panic() {
        let dir = std::env::temp_dir().join(format!("jojo-cfg-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("jojo.toml");
        std::fs::write(&path, "这不是 toml = [").unwrap();

        let cfg = Config::load_from(&path);
        assert_eq!(cfg.provider_name(), "mock");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn workflow_and_disclaimer_config() {
        let file = FileConfig {
            workflow: Some("wf.yml".into()),
            disclaimer: Some(true),
            ..Default::default()
        };
        let cfg = Config::merge_with(Some(file), fake_env(&[]));
        assert_eq!(cfg.workflow_path(), Some("wf.yml"));
        assert!(cfg.disclaimer());

        // 缺省：无 workflow、声明关
        let cfg = Config::merge_with(None, fake_env(&[]));
        assert_eq!(cfg.workflow_path(), None);
        assert!(!cfg.disclaimer());

        // 环境变量覆盖
        let file = FileConfig {
            disclaimer: Some(true),
            ..Default::default()
        };
        let cfg = Config::merge_with(Some(file), fake_env(&[("JOJO_DISCLAIMER", "false")]));
        assert!(!cfg.disclaimer());
    }

    #[test]
    fn mastery_followups_config() {
        let file = FileConfig {
            max_followups: Some(3),
            ..Default::default()
        };
        let cfg = Config::merge_with(Some(file), fake_env(&[]));
        assert_eq!(cfg.mastery_max_followups(), Some(3));

        // 环境变量覆盖（字符串数字）
        let file = FileConfig {
            max_followups: Some(3),
            ..Default::default()
        };
        let cfg = Config::merge_with(Some(file), fake_env(&[("JOJO_MASTERY_MAX_FOLLOWUPS", "0")]));
        assert_eq!(cfg.mastery_max_followups(), Some(0));

        // 未配置 → None（调用方用默认 5）
        let cfg = Config::merge_with(None, fake_env(&[]));
        assert_eq!(cfg.mastery_max_followups(), None);
    }

    #[test]
    fn missing_file_falls_back_to_defaults() {
        let cfg = Config::load_from(Path::new("definitely/not/here.toml"));
        assert_eq!(cfg.provider_name(), "mock");
    }
}
