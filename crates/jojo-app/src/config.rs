//! 配置解析：CLI 参数 > 环境变量（`JOJO_*`）> `jojo.toml` 配置文件 > 内置默认值（PLAN.md M0-5）。
//!
//! 前端共享：CLI / TUI / GUI 都从这里取配置，装配逻辑只写一份。
//!
//! 配置文件查找顺序：`$JOJO_CONFIG` 指向的文件 → 当前目录 `./jojo.toml`。
//! 文件不存在不是错误（全部走默认值 + 环境变量）。
//!
//! 环境变量：
//! - `JOJO_PROVIDER`：mock | magpie | openai | anthropic
//! - `JOJO_API_KEY`：API key（也可写在配置文件里，但不推荐）
//! - `JOJO_BASE_URL`：提供方 API 前缀（包含 /v1）
//! - `JOJO_MODEL`：模型名
//! - `JOJO_SYSTEM`：system prompt

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// `jojo.toml` 文件结构（所有字段可选）。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    /// shell 工具后端：git-bash（默认）| powershell（S3）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_backend: Option<String>,
    /// 自定义 workflow YAML 路径（缺省用内置默认流水线）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    /// 生成声明（Q5：默认关）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disclaimer: Option<bool>,
    /// 费曼追问上限（S4：默认 5，0 = 不限）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_followups: Option<usize>,
    /// 自动放行非只读工具与流水线卡点（等同 `--yes`，永不放行黑名单仍硬拦）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_approve: Option<bool>,
    /// 默认工作区目录（缺省取启动时的当前目录）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

/// 解析后的最终配置（CLI 覆盖在此之前已经叠加）。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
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
    pub auto_approve: Option<bool>,
    pub workspace: Option<String>,
}

/// 用户级全局配置文件路径：`~/.jojo/config.toml`。
pub fn global_config_path() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|home| PathBuf::from(home).join(".jojo").join("config.toml"))
}

/// 配置文件路径：`$JOJO_CONFIG` > `./jojo.toml` > `~/.jojo/config.toml`。
pub fn default_config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("JOJO_CONFIG")
        && !p.is_empty()
    {
        return PathBuf::from(p);
    }
    let local = PathBuf::from("jojo.toml");
    if local.exists() {
        return local;
    }
    if let Some(global) = global_config_path()
        && global.exists()
    {
        return global;
    }
    local
}

/// 保存配置的目标路径：`$JOJO_CONFIG` > 已存在的 `./jojo.toml` > `~/.jojo/config.toml` > `./jojo.toml`。
pub fn save_config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("JOJO_CONFIG")
        && !p.is_empty()
    {
        return PathBuf::from(p);
    }
    let local = PathBuf::from("jojo.toml");
    if local.exists() {
        return local;
    }
    global_config_path().unwrap_or(local)
}

/// 判断路径是否位于用户全局 `~/.jojo/` 目录（默认可安全保存 API Key）。
pub fn is_global_config_path(path: &Path) -> bool {
    let Some(global_dir) = global_config_path().and_then(|p| p.parent().map(PathBuf::from)) else {
        return false;
    };
    let candidate = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let root = std::fs::canonicalize(&global_dir).unwrap_or(global_dir);
    candidate.starts_with(&root)
}

/// 检查已有配置文件中是否保存了非空 `api_key`。
pub fn file_has_api_key(path: &Path) -> bool {
    Config::read_file(path)
        .and_then(|f| f.api_key)
        .is_some_and(|k| !k.trim().is_empty())
}

/// 当前进程环境中生效的 `JOJO_*` 覆盖变量列表。
pub fn active_env_overrides() -> Vec<&'static str> {
    const KEYS: &[&str] = &[
        "JOJO_PROVIDER",
        "JOJO_MODEL",
        "JOJO_BASE_URL",
        "JOJO_API_KEY",
        "JOJO_SHELL_BACKEND",
        "JOJO_WORKFLOW",
        "JOJO_AUTO_APPROVE",
        "JOJO_MASTERY_MAX_FOLLOWUPS",
        "JOJO_WORKSPACE",
    ];
    KEYS.iter()
        .copied()
        .filter(|key| std::env::var(key).is_ok_and(|v| !v.is_empty()))
        .collect()
}

impl Config {
    /// 从默认路径加载配置（环境变量叠加）。
    pub fn load() -> Self {
        Self::load_from(&default_config_path())
    }

    /// 从指定路径加载配置（环境变量叠加）。
    pub fn load_from(path: &Path) -> Self {
        Self::merge_with(Self::read_file(path), |key| std::env::var(key).ok())
    }

    /// 合并前就确定最终协议，防止 CLI 切换协议时沿用其他网关的地址或密钥。
    pub fn load_for(
        provider: Option<String>,
        model: Option<String>,
        base_url: Option<String>,
    ) -> Self {
        let file = Self::read_file(&default_config_path());
        let env_provider = std::env::var("JOJO_PROVIDER")
            .ok()
            .filter(|s| !s.is_empty());
        let switched = provider
            .as_ref()
            .zip(env_provider.as_ref())
            .is_some_and(|(p, e)| (p == "anthropic") != (e == "anthropic"));
        Self::merge_with(file, |key| {
            let env = || std::env::var(key).ok();
            match key {
                "JOJO_PROVIDER" => provider.clone().or_else(env),
                "JOJO_MODEL" if model.is_some() || switched => model.clone(),
                "JOJO_BASE_URL" if base_url.is_some() || switched => base_url.clone(),
                "JOJO_API_KEY" if switched => None,
                _ => env(),
            }
        })
    }

    fn read_file(path: &Path) -> Option<FileConfig> {
        match std::fs::read_to_string(path) {
            Ok(text) => match toml::from_str::<FileConfig>(&text) {
                Ok(cfg) => Some(cfg),
                Err(e) => {
                    eprintln!("警告：解析 {} 失败：{e}", path.display());
                    None
                }
            },
            Err(_) => None, // 文件不存在：正常，走默认值
        }
    }

    /// 文件配置 + 可注入的环境变量（环境变量优先，空值视为未设置）。
    pub(crate) fn merge_with(
        file: Option<FileConfig>,
        env: impl Fn(&str) -> Option<String>,
    ) -> Self {
        let mut file = file.unwrap_or_default();
        let env = |key: &str| env(key).filter(|v| !v.is_empty());
        // 布尔环境变量："1"/"true"/"yes" 为真
        let env_bool = |key: &str| {
            env(key).and_then(|v| match v.trim().to_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => Some(true),
                "0" | "false" | "no" | "off" => Some(false),
                _ => None,
            })
        };
        let provider = env("JOJO_PROVIDER");
        if let Some(name) = &provider
            && (name == "anthropic") != (file.provider.as_deref() == Some("anthropic"))
        {
            // 不把另一个协议在配置文件中的地址、密钥或模型带到新协议。
            file.base_url = None;
            file.api_key = None;
            file.model = None;
        }
        Config {
            provider: provider.or(file.provider),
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
            auto_approve: env_bool("JOJO_AUTO_APPROVE").or(file.auto_approve),
            workspace: env("JOJO_WORKSPACE").or(file.workspace),
        }
    }

    /// 工作区目录配置（非空 trim 后转 `PathBuf`）。
    pub fn workspace_path(&self) -> Option<PathBuf> {
        self.workspace
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    }

    /// 转为可序列化的 `FileConfig`（`include_api_key == false` 时强制剔除密钥）。
    pub fn to_file_config(&self, include_api_key: bool) -> FileConfig {
        FileConfig {
            provider: self.provider.clone(),
            model: self.model.clone(),
            base_url: self.base_url.clone(),
            api_key: if include_api_key {
                self.api_key.clone().filter(|k| !k.trim().is_empty())
            } else {
                None
            },
            system: self.system.clone(),
            shell_backend: self.shell_backend.clone(),
            workflow: self.workflow.clone(),
            disclaimer: self.disclaimer,
            max_followups: self.max_followups,
            auto_approve: self.auto_approve,
            workspace: self
                .workspace
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        }
    }

    /// 原子保存配置到 TOML 文件（自动创建父目录；Unix 含密钥时设 `0o600`）。
    pub fn save_to(&self, path: &Path, include_api_key: bool) -> Result<()> {
        let file_cfg = self.to_file_config(include_api_key);
        let restrict = file_cfg.api_key.is_some();
        let text = toml::to_string_pretty(&file_cfg).context("序列化配置 TOML 失败")?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("创建配置目录 {} 失败", parent.display()))?;
        }
        let tmp = path.with_extension(format!("toml.tmp.{}", std::process::id()));
        write_config_file(&tmp, text.as_bytes(), restrict)
            .with_context(|| format!("写入临时配置文件 {} 失败", tmp.display()))?;
        std::fs::rename(&tmp, path)
            .with_context(|| format!("覆盖配置文件 {} 失败", path.display()))?;
        Ok(())
    }

    /// provider 名称：显式配置优先；若配了 `base_url` 自动推断为 `openai`；否则默认 `mock`。
    pub fn provider_name(&self) -> &str {
        if let Some(p) = self.provider.as_deref() {
            p
        } else if self.base_url.is_some() {
            "openai"
        } else {
            "mock"
        }
    }

    /// 模型名。显式设置优先，否则按提供方选用预设。
    pub fn model_or_default(&self) -> String {
        self.model
            .clone()
            .unwrap_or_else(|| match self.provider_name() {
                "magpie" => "minimax-code/MiniMax-M3.1-Flash".to_string(),
                "anthropic" => "claude-sonnet-4-6".to_string(),
                _ => "gpt-4o-mini".to_string(),
            })
    }

    /// 是否自动放行非只读工具与卡点（`--yes` / `JOJO_AUTO_APPROVE`；黑名单仍硬拦）。
    pub fn auto_approve(&self) -> bool {
        self.auto_approve.unwrap_or(false)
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

    /// 各协议的 API 前缀。
    pub fn base_url_or_default(&self) -> String {
        self.base_url
            .clone()
            .unwrap_or_else(|| match self.provider_name() {
                "magpie" => "http://127.0.0.1:3425/v1".to_string(),
                "anthropic" => jojo_llm::AnthropicProvider::DEFAULT_BASE_URL.to_string(),
                _ => "https://api.openai.com/v1".to_string(),
            })
    }
}

#[cfg(unix)]
fn write_config_file(path: &Path, bytes: &[u8], restrict: bool) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    if restrict {
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn write_config_file(path: &Path, bytes: &[u8], _restrict: bool) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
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
    fn switching_protocols_does_not_inherit_a_different_gateway() {
        for (old, new) in [("magpie", "anthropic"), ("anthropic", "openai")] {
            let file = FileConfig {
                provider: Some(old.into()),
                model: Some("other".into()),
                base_url: Some("http://localhost:3425/v1".into()),
                api_key: Some("other-key".into()),
                ..Default::default()
            };
            let cfg = Config::merge_with(Some(file), fake_env(&[("JOJO_PROVIDER", new)]));
            assert_eq!(cfg.provider_name(), new);
            assert_eq!((cfg.model, cfg.base_url, cfg.api_key), (None, None, None));
        }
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

    #[test]
    fn magpie_preset_and_base_url_inference() {
        let cfg = Config {
            provider: Some("magpie".into()),
            ..Default::default()
        };
        assert_eq!(cfg.base_url_or_default(), "http://127.0.0.1:3425/v1");
        assert_eq!(cfg.model_or_default(), "minimax-code/MiniMax-M3.1-Flash");

        // 仅配 base_url 未写 provider → 自动推断 openai
        let inferred = Config {
            base_url: Some("http://127.0.0.1:11434/v1".into()),
            ..Default::default()
        };
        assert_eq!(inferred.provider_name(), "openai");
    }

    #[test]
    fn save_and_reload_roundtrip_respects_include_api_key_and_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("config.toml");
        let cfg = Config {
            provider: Some("openai".into()),
            model: Some("deepseek-chat".into()),
            base_url: Some("https://api.deepseek.com/v1".into()),
            api_key: Some("sk-secret-roundtrip".into()),
            shell_backend: Some("powershell".into()),
            workflow: Some("wf.yml".into()),
            disclaimer: Some(true),
            max_followups: Some(3),
            auto_approve: Some(true),
            workspace: Some("C:\\work\\hw".into()),
            system: Some("你是助教".into()),
        };

        // 不含 api_key 写入时，文件中绝不能出现密钥明文
        cfg.save_to(&path, false).unwrap();
        let raw_no_key = std::fs::read_to_string(&path).unwrap();
        assert!(!raw_no_key.contains("sk-secret-roundtrip"));
        assert!(!file_has_api_key(&path));
        let loaded_no_key = Config::merge_with(Config::read_file(&path), fake_env(&[]));
        assert_eq!(loaded_no_key.api_key, None);
        assert_eq!(loaded_no_key.provider.as_deref(), Some("openai"));
        assert_eq!(loaded_no_key.model.as_deref(), Some("deepseek-chat"));
        assert_eq!(loaded_no_key.shell_backend.as_deref(), Some("powershell"));
        assert_eq!(loaded_no_key.workflow.as_deref(), Some("wf.yml"));
        assert_eq!(loaded_no_key.max_followups, Some(3));
        assert_eq!(loaded_no_key.auto_approve, Some(true));
        assert_eq!(
            loaded_no_key.workspace_path(),
            Some(PathBuf::from("C:\\work\\hw"))
        );

        // 含 api_key 写入时可完整往返
        cfg.save_to(&path, true).unwrap();
        assert!(file_has_api_key(&path));
        let loaded_with_key = Config::merge_with(Config::read_file(&path), fake_env(&[]));
        assert_eq!(
            loaded_with_key.api_key.as_deref(),
            Some("sk-secret-roundtrip")
        );
        assert_eq!(loaded_with_key.system.as_deref(), Some("你是助教"));
        assert_eq!(loaded_with_key.disclaimer, Some(true));
    }
}
