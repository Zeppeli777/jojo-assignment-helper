//! Vault 数据模型：敏感分级、条目定义、脱敏元数据与键名/域名校验。

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use super::placeholder::VaultPolicyError;

/// Vault 核心错误类型。
#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error(
        "无效的 Vault 键名 `{0}`（仅允许字母/数字开头，含字母、数字、`_`、`-`、`.`，长度 1..=64 且不含 `..`）"
    )]
    InvalidKey(String),

    #[error("加密/解密失败: {0}")]
    Crypto(String),

    #[error("系统凭据库主密钥错误: {0}")]
    Keyring(String),

    #[error("Vault 密文文件损坏: {0}")]
    Corrupt(String),

    #[error("无法确定 Vault 存储路径: {0}")]
    Path(String),

    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),

    #[error("Vault 策略拒绝: {0}")]
    Policy(#[from] VaultPolicyError),
}

/// 变量敏感级别（双分级隔离）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sensitivity {
    /// 普通个人资料：姓名、学号、学校、学院、班级、邮箱、站点 URL 等。
    /// 允许展开到作业文件（write/patch）、Workflow 报告工件、Shell、GUI 输入与 Web Fetch。
    Profile,
    /// 高敏凭证：登录密码、API Token、Cookie、Session 等。
    /// 严禁展开到作业文件与 Workflow 工件；仅允许在瞬态执行通道（GUI type_text、
    /// 受控 shell、域名匹配的 web_fetch）展开，且全程强制审批与反向脱敏。
    Secret,
}

impl Sensitivity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Profile => "profile",
            Self::Secret => "secret",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "profile" | "info" | "public" => Some(Self::Profile),
            "secret" | "password" | "credential" => Some(Self::Secret),
            _ => None,
        }
    }

    pub fn is_secret(&self) -> bool {
        matches!(self, Self::Secret)
    }
}

impl fmt::Display for Sensitivity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 单条 Vault 记录（持久化于加密载荷内，绝不直接暴露给 LLM）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultEntry {
    /// 唯一键名（命名空间风格，如 `student.id`、`site.chaoxing.password`）。
    pub key: String,
    /// 真实明文值。
    pub value: String,
    /// 敏感级别。
    pub sensitivity: Sensitivity,
    /// 人类/模型可读说明（如 "学习通登录密码"、"学号（实验报告封面）"）。
    #[serde(default)]
    pub description: String,
    /// 关联站点域名（可选，如 `["chaoxing.com"]`）。
    #[serde(default)]
    pub domains: Vec<String>,
    /// 允许展开的工具白名单（可选；空 = 按 sensitivity 默认策略）。
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    /// 分组标签（可选）。
    #[serde(default)]
    pub tags: Vec<String>,
    /// 最近更新时间戳（Unix 秒）。
    #[serde(default)]
    pub updated_at: u64,
}

impl VaultEntry {
    pub fn new(key: impl Into<String>, value: impl Into<String>, sensitivity: Sensitivity) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
            sensitivity,
            description: String::new(),
            domains: Vec::new(),
            allowed_tools: Vec::new(),
            tags: Vec::new(),
            updated_at: now_secs(),
        }
    }

    pub fn profile(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self::new(key, value, Sensitivity::Profile)
    }

    pub fn secret(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self::new(key, value, Sensitivity::Secret)
    }

    pub fn with_description(mut self, desc: impl Into<String>) -> Self {
        self.description = desc.into();
        self
    }

    pub fn with_domains(mut self, domains: Vec<String>) -> Self {
        self.domains = domains
            .into_iter()
            .filter_map(|d| extract_domain(&d))
            .collect();
        self
    }

    pub fn with_allowed_tools(mut self, tools: Vec<String>) -> Self {
        self.allowed_tools = tools
            .into_iter()
            .map(|t| t.trim().to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        self
    }

    pub fn with_tags(mut self, tags: Vec<String>) -> Self {
        self.tags = tags
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        self
    }

    /// 投影为脱敏元数据（类型层面不含 `value`）。
    pub fn meta(&self) -> VaultEntryMeta {
        VaultEntryMeta {
            placeholder: format_placeholder(&self.key),
            key: self.key.clone(),
            sensitivity: self.sensitivity,
            description: self.description.clone(),
            domains: self.domains.clone(),
            allowed_tools: self.allowed_tools.clone(),
            tags: self.tags.clone(),
        }
    }

    /// 元数据检索过滤（匹配 key、description、domains、tags；绝不匹配明文 value）。
    pub fn matches_filter(
        &self,
        query: Option<&str>,
        sensitivity: Option<Sensitivity>,
        domain: Option<&str>,
    ) -> bool {
        if let Some(s) = sensitivity
            && self.sensitivity != s
        {
            return false;
        }
        if let Some(d) = domain
            && !d.trim().is_empty()
        {
            let target = extract_domain(d).unwrap_or_else(|| d.trim().to_ascii_lowercase());
            let matched = self
                .domains
                .iter()
                .any(|item| domain_matches(&target, item) || domain_matches(item, &target));
            if !matched {
                return false;
            }
        }
        if let Some(q) = query
            && !q.trim().is_empty()
        {
            let needle = q.trim().to_ascii_lowercase();
            let in_key = self.key.to_ascii_lowercase().contains(&needle);
            let in_desc = self.description.to_ascii_lowercase().contains(&needle);
            let in_domains = self
                .domains
                .iter()
                .any(|d| d.to_ascii_lowercase().contains(&needle));
            let in_tags = self
                .tags
                .iter()
                .any(|t| t.to_ascii_lowercase().contains(&needle));
            if !(in_key || in_desc || in_domains || in_tags) {
                return false;
            }
        }
        true
    }
}

/// 暴露给 LLM / `vault_list` / Prompt 的脱敏视图（结构上不含 `value` 字段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VaultEntryMeta {
    pub key: String,
    pub placeholder: String,
    pub sensitivity: Sensitivity,
    pub description: String,
    pub domains: Vec<String>,
    pub allowed_tools: Vec<String>,
    pub tags: Vec<String>,
}

/// 持久化于加密信封中的明文数据结构。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultData {
    #[serde(default)]
    pub entries: BTreeMap<String, VaultEntry>,
}

/// 校验键名格式：`^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,63}$` 且不含 `..`。
pub fn validate_key(key: &str) -> Result<(), VaultError> {
    if key.is_empty() || key.len() > 64 || key.contains("..") {
        return Err(VaultError::InvalidKey(key.to_string()));
    }
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return Err(VaultError::InvalidKey(key.to_string()));
    };
    if !first.is_ascii_alphanumeric() {
        return Err(VaultError::InvalidKey(key.to_string()));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')) {
        return Err(VaultError::InvalidKey(key.to_string()));
    }
    Ok(())
}

/// 格式化标准占位符：`{{vault:<key>}}`。
pub fn format_placeholder(key: &str) -> String {
    format!("{{{{vault:{key}}}}}")
}

/// 固定掩码展示（不泄露密码长度与字符）。
pub fn mask_value(_value: &str) -> &'static str {
    "••••••••"
}

/// 从 URL 或域名文本提取小写主机名（去掉协议、用户信息、端口与路径）。
pub fn extract_domain(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let after_scheme = match trimmed.split_once("://") {
        Some((_, rest)) => rest,
        None => trimmed,
    };
    // 去掉路径 / 查询 / 锚点
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    if authority.is_empty() {
        return None;
    }
    // 去掉 userinfo@
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    // 去掉端口（兼容 IPv6 `[::1]:8080`）
    let host = if host_port.starts_with('[') {
        host_port
            .split(']')
            .next()
            .map(|h| h.trim_start_matches('['))
            .unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() { None } else { Some(host) }
}

/// 域名匹配：精确相等或合法子域名（`sub.chaoxing.com` 匹配 `chaoxing.com`，
/// 但 `evilchaoxing.com` 不匹配）。
pub fn domain_matches(host: &str, allowed_domain: &str) -> bool {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let allowed = allowed_domain
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() || allowed.is_empty() {
        return false;
    }
    host == allowed
        || host
            .strip_suffix(&allowed)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_keys_strictly() {
        assert!(validate_key("student.id").is_ok());
        assert!(validate_key("site.chaoxing_v2.pass-1").is_ok());
        assert!(validate_key("a").is_ok());

        assert!(validate_key("").is_err());
        assert!(validate_key(".hidden").is_err());
        assert!(validate_key("-dash").is_err());
        assert!(validate_key("a..b").is_err());
        assert!(validate_key("has space").is_err());
        assert!(validate_key("中文").is_err());
        assert!(validate_key(&"a".repeat(65)).is_err());
    }

    #[test]
    fn extracts_and_matches_domains_safely() {
        assert_eq!(
            extract_domain("https://passport2.Chaoxing.com:8443/login?a=1"),
            Some("passport2.chaoxing.com".into())
        );
        assert_eq!(
            extract_domain("http://user:pass@oj.edu.cn/submit"),
            Some("oj.edu.cn".into())
        );
        assert_eq!(extract_domain("github.com"), Some("github.com".into()));
        assert_eq!(extract_domain("   "), None);

        assert!(domain_matches("chaoxing.com", "chaoxing.com"));
        assert!(domain_matches("passport2.chaoxing.com", "chaoxing.com"));
        assert!(!domain_matches("evilchaoxing.com", "chaoxing.com"));
        assert!(!domain_matches("chaoxing.com.evil.org", "chaoxing.com"));
    }

    #[test]
    fn filter_never_matches_secret_value() {
        let entry = VaultEntry::secret("site.oj.password", "SuperUniquePwd987")
            .with_description("OJ 登录密码")
            .with_domains(vec!["oj.edu.cn".into()]);
        assert!(entry.matches_filter(Some("oj"), None, None));
        assert!(entry.matches_filter(None, Some(Sensitivity::Secret), None));
        assert!(entry.matches_filter(None, None, Some("https://sub.oj.edu.cn/login")));
        // 绝不通过明文密码本身命中检索（防侧信道探测密码）
        assert!(!entry.matches_filter(Some("SuperUniquePwd987"), None, None));
    }
}
