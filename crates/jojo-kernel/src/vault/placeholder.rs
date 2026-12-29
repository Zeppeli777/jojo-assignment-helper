//! 占位符解析、双分级策略校验、JSON/文本展开（Hydrate）与双向反向脱敏（Redact）。

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use regex::Regex;
use serde_json::Value;

use super::model::{Sensitivity, VaultEntry, domain_matches, extract_domain, format_placeholder};

/// 占位符正则：`{{vault:<key>}}`。
static PLACEHOLDER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{\{vault:([a-zA-Z0-9][a-zA-Z0-9_.-]{0,63})\}\}")
        .expect("Vault 占位符正则编译失败")
});

/// 展开通道，决定 `Profile` / `Secret` 的安全边界。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HydrateChannel<'a> {
    /// ReAct 工具调用通道。
    Tool {
        name: &'a str,
        /// `web_fetch` 等联网工具的目标 URL（用于校验 `domains` 白名单）。
        target_url: Option<&'a str>,
    },
    /// GUI 视觉回路 `ComputerUseSession` 的 `type` 动作。
    GuiVisionType,
    /// Workflow 工件落盘通道（仅允许 `Profile`，严禁 `Secret`）。
    WorkflowArtifact,
}

impl HydrateChannel<'_> {
    pub fn label(&self) -> String {
        match self {
            Self::Tool { name, .. } => format!("工具 `{name}`"),
            Self::GuiVisionType => "GUI 视觉输入（type）".to_string(),
            Self::WorkflowArtifact => "Workflow 工件落盘".to_string(),
        }
    }
}

/// 策略拒绝错误（直接回喂给 LLM，使其能理解原因并调整方案）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VaultPolicyError {
    #[error(
        "Vault 变量不存在：{placeholder}。请先调用 `vault_list` 查看可用变量，或提示用户在终端执行 `jojo vault set {key}` 录入后再继续（切勿让用户在对话中直接粘贴密码）。"
    )]
    UnknownKey { key: String, placeholder: String },

    #[error(
        "安全策略拒绝：变量 {placeholder} 为 {sensitivity} 敏感级，禁止用于 {channel}（{reason}）。"
    )]
    ChannelDenied {
        key: String,
        placeholder: String,
        sensitivity: Sensitivity,
        channel: String,
        reason: String,
    },

    #[error(
        "安全策略拒绝：变量 {placeholder} 限制仅可用于工具 {allowed_tools:?}，不允许用于 `{tool}`。"
    )]
    ToolNotAllowed {
        key: String,
        placeholder: String,
        tool: String,
        allowed_tools: Vec<String>,
    },

    #[error(
        "安全策略拒绝：变量 {placeholder} 绑定的允许域名为 {allowed_domains:?}，目标主机 `{host}` 不在白名单内。"
    )]
    DomainDenied {
        key: String,
        placeholder: String,
        host: String,
        allowed_domains: Vec<String>,
    },
}

/// 预检报告：记录本次调用引用到的所有变量键名（不含明文）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InspectionReport {
    pub referenced_keys: Vec<String>,
    pub secret_keys: Vec<String>,
}

impl InspectionReport {
    pub fn has_placeholders(&self) -> bool {
        !self.referenced_keys.is_empty()
    }

    pub fn has_secret(&self) -> bool {
        !self.secret_keys.is_empty()
    }
}

/// Workflow 工件展开结果（仅展开 `Profile`，`Secret` 与未知 key 保持原样并记录告警）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArtifactHydration {
    pub text: String,
    pub expanded_keys: Vec<String>,
    pub blocked_secrets: Vec<String>,
    pub unknown_keys: Vec<String>,
}

/// 提取文本中所有占位符的键名（保序去重）。
pub fn extract_placeholder_keys(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut keys = Vec::new();
    for cap in PLACEHOLDER_RE.captures_iter(text) {
        if let Some(m) = cap.get(1) {
            let key = m.as_str().to_string();
            if seen.insert(key.clone()) {
                keys.push(key);
            }
        }
    }
    keys
}

/// 递归提取 JSON 所有字符串叶子里的占位符键名（保序去重）。
pub fn extract_placeholder_keys_json(value: &Value) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut keys = Vec::new();
    collect_keys_json(value, &mut seen, &mut keys);
    keys
}

fn collect_keys_json(value: &Value, seen: &mut HashSet<String>, out: &mut Vec<String>) {
    match value {
        Value::String(s) => {
            for cap in PLACEHOLDER_RE.captures_iter(s) {
                if let Some(m) = cap.get(1) {
                    let key = m.as_str().to_string();
                    if seen.insert(key.clone()) {
                        out.push(key);
                    }
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_keys_json(item, seen, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_keys_json(v, seen, out);
            }
        }
        _ => {}
    }
}

/// 校验单个条目是否允许在指定通道展开。
pub fn check_entry_allowed(
    entry: &VaultEntry,
    channel: &HydrateChannel<'_>,
) -> Result<(), VaultPolicyError> {
    let placeholder = format_placeholder(&entry.key);

    // 1. 若条目显式配置了 allowed_tools，优先硬校验
    if !entry.allowed_tools.is_empty() {
        let allowed = match channel {
            HydrateChannel::Tool { name, .. } => entry
                .allowed_tools
                .iter()
                .any(|t| t.eq_ignore_ascii_case(name)),
            HydrateChannel::GuiVisionType => entry
                .allowed_tools
                .iter()
                .any(|t| t.eq_ignore_ascii_case("type_text") || t.eq_ignore_ascii_case("gui")),
            HydrateChannel::WorkflowArtifact => entry
                .allowed_tools
                .iter()
                .any(|t| t.eq_ignore_ascii_case("artifact") || t.eq_ignore_ascii_case("workflow")),
        };
        if !allowed {
            return Err(VaultPolicyError::ToolNotAllowed {
                key: entry.key.clone(),
                placeholder,
                tool: channel.label(),
                allowed_tools: entry.allowed_tools.clone(),
            });
        }
    }

    // 2. 按敏感级别 + 通道执行双分级隔离策略
    match entry.sensitivity {
        Sensitivity::Profile => Ok(()),
        Sensitivity::Secret => match channel {
            HydrateChannel::GuiVisionType => Ok(()),
            HydrateChannel::WorkflowArtifact => Err(VaultPolicyError::ChannelDenied {
                key: entry.key.clone(),
                placeholder,
                sensitivity: entry.sensitivity,
                channel: channel.label(),
                reason: "严禁把密码/凭证写入可进 git 的作业工件文件".into(),
            }),
            HydrateChannel::Tool { name, target_url } => {
                let lower = name.to_ascii_lowercase();
                match lower.as_str() {
                    "type_text" | "shell" => Ok(()),
                    "web_fetch" => {
                        if entry.domains.is_empty() {
                            return Err(VaultPolicyError::ChannelDenied {
                                key: entry.key.clone(),
                                placeholder,
                                sensitivity: entry.sensitivity,
                                channel: channel.label(),
                                reason: "secret 用于 web_fetch 前必须先绑定允许域名（--domain）"
                                    .into(),
                            });
                        }
                        let Some(url) = target_url else {
                            return Err(VaultPolicyError::ChannelDenied {
                                key: entry.key.clone(),
                                placeholder,
                                sensitivity: entry.sensitivity,
                                channel: channel.label(),
                                reason: "无法提取目标 URL 进行域名白名单校验".into(),
                            });
                        };
                        let Some(host) = extract_domain(url) else {
                            return Err(VaultPolicyError::ChannelDenied {
                                key: entry.key.clone(),
                                placeholder,
                                sensitivity: entry.sensitivity,
                                channel: channel.label(),
                                reason: format!("无法解析 URL 主机名：{url}"),
                            });
                        };
                        if entry.domains.iter().any(|d| domain_matches(&host, d)) {
                            Ok(())
                        } else {
                            Err(VaultPolicyError::DomainDenied {
                                key: entry.key.clone(),
                                placeholder,
                                host,
                                allowed_domains: entry.domains.clone(),
                            })
                        }
                    }
                    _ => Err(VaultPolicyError::ChannelDenied {
                        key: entry.key.clone(),
                        placeholder,
                        sensitivity: entry.sensitivity,
                        channel: channel.label(),
                        reason: "secret 仅允许在 type_text / shell 或已绑定域名的 web_fetch 等瞬态通道展开，禁止写入文件或发往搜索引擎".into(),
                    }),
                }
            }
        },
    }
}

/// 预检文本中全部占位符。
pub fn inspect_str(
    entries: &BTreeMap<String, VaultEntry>,
    text: &str,
    channel: &HydrateChannel<'_>,
) -> Result<InspectionReport, VaultPolicyError> {
    let keys = extract_placeholder_keys(text);
    inspect_keys(entries, keys, channel)
}

/// 预检 JSON 参数中全部占位符。
pub fn inspect_json(
    entries: &BTreeMap<String, VaultEntry>,
    value: &Value,
    channel: &HydrateChannel<'_>,
) -> Result<InspectionReport, VaultPolicyError> {
    let keys = extract_placeholder_keys_json(value);
    inspect_keys(entries, keys, channel)
}

fn inspect_keys(
    entries: &BTreeMap<String, VaultEntry>,
    keys: Vec<String>,
    channel: &HydrateChannel<'_>,
) -> Result<InspectionReport, VaultPolicyError> {
    let mut report = InspectionReport::default();
    for key in keys {
        let Some(entry) = entries.get(&key) else {
            return Err(VaultPolicyError::UnknownKey {
                placeholder: format_placeholder(&key),
                key,
            });
        };
        check_entry_allowed(entry, channel)?;
        if entry.sensitivity.is_secret() {
            report.secret_keys.push(key.clone());
        }
        report.referenced_keys.push(key);
    }
    Ok(report)
}

/// 按策略校验并展开单段文本中的占位符。
pub fn hydrate_str(
    entries: &BTreeMap<String, VaultEntry>,
    text: &str,
    channel: &HydrateChannel<'_>,
) -> Result<String, VaultPolicyError> {
    inspect_str(entries, text, channel)?;
    if !PLACEHOLDER_RE.is_match(text) {
        return Ok(text.to_string());
    }
    let replaced = PLACEHOLDER_RE.replace_all(text, |caps: &regex::Captures| {
        let key = &caps[1];
        entries
            .get(key)
            .map(|e| e.value.clone())
            .unwrap_or_else(|| caps.get(0).map(|m| m.as_str()).unwrap_or("").to_string())
    });
    Ok(replaced.into_owned())
}

/// 按策略校验并递归展开 JSON 参数中所有字符串叶子。
pub fn hydrate_json(
    entries: &BTreeMap<String, VaultEntry>,
    value: &Value,
    channel: &HydrateChannel<'_>,
) -> Result<Value, VaultPolicyError> {
    inspect_json(entries, value, channel)?;
    Ok(hydrate_json_unchecked(entries, value))
}

fn hydrate_json_unchecked(entries: &BTreeMap<String, VaultEntry>, value: &Value) -> Value {
    match value {
        Value::String(s) => {
            if !PLACEHOLDER_RE.is_match(s) {
                return Value::String(s.clone());
            }
            let out = PLACEHOLDER_RE.replace_all(s, |caps: &regex::Captures| {
                let key = &caps[1];
                entries
                    .get(key)
                    .map(|e| e.value.clone())
                    .unwrap_or_else(|| caps.get(0).map(|m| m.as_str()).unwrap_or("").to_string())
            });
            Value::String(out.into_owned())
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| hydrate_json_unchecked(entries, v))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), hydrate_json_unchecked(entries, v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Workflow 工件落盘专用展开：仅展开 `Profile`，`Secret` 与未知 key 原样保留并记录。
pub fn hydrate_artifact_text(
    entries: &BTreeMap<String, VaultEntry>,
    text: &str,
) -> ArtifactHydration {
    if !PLACEHOLDER_RE.is_match(text) {
        return ArtifactHydration {
            text: text.to_string(),
            ..Default::default()
        };
    }

    let mut expanded_seen = HashSet::new();
    let mut blocked_seen = HashSet::new();
    let mut unknown_seen = HashSet::new();
    let mut expanded_keys = Vec::new();
    let mut blocked_secrets = Vec::new();
    let mut unknown_keys = Vec::new();

    let channel = HydrateChannel::WorkflowArtifact;
    let out = PLACEHOLDER_RE.replace_all(text, |caps: &regex::Captures| {
        let full = caps.get(0).map(|m| m.as_str()).unwrap_or("");
        let key = &caps[1];
        match entries.get(key) {
            Some(entry) if check_entry_allowed(entry, &channel).is_ok() => {
                if expanded_seen.insert(key.to_string()) {
                    expanded_keys.push(key.to_string());
                }
                entry.value.clone()
            }
            Some(_) => {
                if blocked_seen.insert(key.to_string()) {
                    blocked_secrets.push(key.to_string());
                }
                full.to_string()
            }
            None => {
                if unknown_seen.insert(key.to_string()) {
                    unknown_keys.push(key.to_string());
                }
                full.to_string()
            }
        }
    });

    ArtifactHydration {
        text: out.into_owned(),
        expanded_keys,
        blocked_secrets,
        unknown_keys,
    }
}

/// 反向脱敏：将输出文本中的敏感明文替换回占位符或 `[REDACTED:{{vault:<key>}}]`。
///
/// 采用非重叠区间扫描 + 最长优先策略，避免替换结果自身被二次命中或短串截断长串。
pub fn redact_text(entries: &BTreeMap<String, VaultEntry>, text: &str) -> String {
    if text.is_empty() || entries.is_empty() {
        return text.to_string();
    }

    // (needle, replacement, is_secret, key)
    let mut rules: Vec<(String, String, bool, &str)> = Vec::new();
    for entry in entries.values() {
        let placeholder = format_placeholder(&entry.key);
        match entry.sensitivity {
            Sensitivity::Secret => {
                if entry.value.chars().count() < 3 {
                    continue;
                }
                let mask = format!("[REDACTED:{placeholder}]");
                rules.push((entry.value.clone(), mask.clone(), true, entry.key.as_str()));
                if entry.value.len() >= 6 {
                    let b64 = B64.encode(entry.value.as_bytes());
                    if b64 != entry.value {
                        rules.push((b64, mask.clone(), true, entry.key.as_str()));
                    }
                    let url_upper = percent_encode(&entry.value, true);
                    if url_upper != entry.value {
                        rules.push((url_upper.clone(), mask.clone(), true, entry.key.as_str()));
                        let url_lower = percent_encode(&entry.value, false);
                        if url_lower != url_upper {
                            rules.push((url_lower, mask, true, entry.key.as_str()));
                        }
                    }
                }
            }
            Sensitivity::Profile => {
                // UTF-8 字节 >= 6（2+ 中文字符或 6+ ASCII 字符：学号/姓名/邮箱/URL），避免误伤 "1"/"CS"
                if entry.value.len() >= 6 {
                    rules.push((entry.value.clone(), placeholder, false, entry.key.as_str()));
                }
            }
        }
    }

    if rules.is_empty() {
        return text.to_string();
    }

    // 最长优先；等长时 Secret 优先于 Profile；最后按键名字典序保确定性
    rules.sort_by(|a, b| {
        b.0.len()
            .cmp(&a.0.len())
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.3.cmp(b.3))
    });

    // 非重叠区间收集：(start, end, replacement)
    let mut spans: Vec<(usize, usize, &str)> = Vec::new();
    for (needle, replacement, _, _) in &rules {
        if needle.is_empty() || needle.len() > text.len() {
            continue;
        }
        for (start, _) in text.match_indices(needle.as_str()) {
            let end = start + needle.len();
            let overlaps = spans.iter().any(|(s, e, _)| start < *e && end > *s);
            if !overlaps {
                spans.push((start, end, replacement.as_str()));
            }
        }
    }

    if spans.is_empty() {
        return text.to_string();
    }

    spans.sort_unstable_by_key(|(start, _, _)| *start);

    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for (start, end, replacement) in spans {
        out.push_str(&text[cursor..start]);
        out.push_str(replacement);
        cursor = end;
    }
    out.push_str(&text[cursor..]);
    out
}

/// RFC 3986 百分号编码（用于反向脱敏 URL 编码后的密码回显）。
fn percent_encode(input: &str, uppercase: bool) -> String {
    const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";
    const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";
    let table = if uppercase { HEX_UPPER } else { HEX_LOWER };
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(table[(b >> 4) as usize] as char);
            out.push(table[(b & 0x0F) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_entries() -> BTreeMap<String, VaultEntry> {
        let mut map = BTreeMap::new();
        for e in [
            VaultEntry::profile("student.id", "2024001234").with_description("学号"),
            VaultEntry::profile("student.name", "张小明").with_description("姓名"),
            VaultEntry::profile("student.grade", "A").with_description("短值"),
            VaultEntry::secret("site.oj.password", "P@ss\"word\\123!")
                .with_description("OJ 密码")
                .with_domains(vec!["oj.edu.cn".into()]),
            VaultEntry::secret("site.gui_only.password", "GuiOnly#999")
                .with_allowed_tools(vec!["type_text".into()]),
            VaultEntry::secret("site.nodomain.token", "tok_secret_abcdef"),
        ] {
            map.insert(e.key.clone(), e);
        }
        map
    }

    #[test]
    fn profile_allowed_on_write_and_json_hydration_preserves_quotes() {
        let entries = sample_entries();
        let args = json!({
            "path": "{{vault:student.id}}_report.md",
            "content": "姓名：{{vault:student.name}}\n学号：{{vault:student.id}}"
        });
        let ch = HydrateChannel::Tool {
            name: "write",
            target_url: None,
        };
        let report = inspect_json(&entries, &args, &ch).unwrap();
        // `serde_json` map 顺序随 workspace 是否启用 `preserve_order` 变化，这里按集合语义排序断言。
        let mut sorted_keys = report.referenced_keys.clone();
        sorted_keys.sort();
        assert_eq!(sorted_keys, vec!["student.id", "student.name"]);
        assert!(!report.has_secret());

        let hydrated = hydrate_json(&entries, &args, &ch).unwrap();
        assert_eq!(hydrated["path"], "2024001234_report.md");
        assert_eq!(hydrated["content"], "姓名：张小明\n学号：2024001234");
    }

    #[test]
    fn secret_blocked_on_write_patch_and_web_search() {
        let entries = sample_entries();
        let args = json!({"path": "leak.txt", "content": "{{vault:site.oj.password}}"});
        for tool in ["write", "patch", "read", "search", "web_search"] {
            let err = hydrate_json(
                &entries,
                &args,
                &HydrateChannel::Tool {
                    name: tool,
                    target_url: None,
                },
            )
            .unwrap_err();
            assert!(
                matches!(err, VaultPolicyError::ChannelDenied { .. }),
                "{tool} 应拒绝 secret，实际 {err:?}"
            );
        }
    }

    #[test]
    fn secret_allowed_on_shell_and_type_text_with_special_chars() {
        let entries = sample_entries();
        let args = json!({"text": "{{vault:site.oj.password}}"});
        let hydrated = hydrate_json(
            &entries,
            &args,
            &HydrateChannel::Tool {
                name: "type_text",
                target_url: None,
            },
        )
        .unwrap();
        assert_eq!(hydrated["text"], "P@ss\"word\\123!");

        let shell_args = json!({"command": "echo {{vault:site.oj.password}}"});
        let report = inspect_json(
            &entries,
            &shell_args,
            &HydrateChannel::Tool {
                name: "shell",
                target_url: None,
            },
        )
        .unwrap();
        assert!(report.has_secret());
        assert_eq!(report.secret_keys, vec!["site.oj.password"]);
    }

    #[test]
    fn secret_web_fetch_requires_matching_domain() {
        let entries = sample_entries();
        let args = json!({"url": "https://sub.oj.edu.cn/api?p={{vault:site.oj.password}}"});
        // 匹配允许域名 → 放行
        assert!(
            hydrate_json(
                &entries,
                &args,
                &HydrateChannel::Tool {
                    name: "web_fetch",
                    target_url: args["url"].as_str(),
                },
            )
            .is_ok()
        );
        // 域名不匹配 → DomainDenied
        let evil = json!({"url": "https://evil-oj.edu.cn/steal?p={{vault:site.oj.password}}"});
        let err = hydrate_json(
            &entries,
            &evil,
            &HydrateChannel::Tool {
                name: "web_fetch",
                target_url: evil["url"].as_str(),
            },
        )
        .unwrap_err();
        assert!(matches!(err, VaultPolicyError::DomainDenied { .. }));

        // 未绑定域名的 secret → web_fetch 拒绝
        let no_dom = json!({"url": "https://example.com/?t={{vault:site.nodomain.token}}"});
        let err = hydrate_json(
            &entries,
            &no_dom,
            &HydrateChannel::Tool {
                name: "web_fetch",
                target_url: no_dom["url"].as_str(),
            },
        )
        .unwrap_err();
        assert!(matches!(err, VaultPolicyError::ChannelDenied { .. }));
    }

    #[test]
    fn allowed_tools_restricts_even_shell() {
        let entries = sample_entries();
        let args = json!({"command": "{{vault:site.gui_only.password}}"});
        let err = hydrate_json(
            &entries,
            &args,
            &HydrateChannel::Tool {
                name: "shell",
                target_url: None,
            },
        )
        .unwrap_err();
        assert!(matches!(err, VaultPolicyError::ToolNotAllowed { .. }));

        // GuiVisionType 对应 type_text → 放行
        assert_eq!(
            hydrate_str(
                &entries,
                "{{vault:site.gui_only.password}}",
                &HydrateChannel::GuiVisionType
            )
            .unwrap(),
            "GuiOnly#999"
        );
    }

    #[test]
    fn artifact_hydration_expands_profile_only_and_keeps_secrets_intact() {
        let entries = sample_entries();
        let text = "姓名：{{vault:student.name}}\n学号：{{vault:student.id}}\n密码：{{vault:site.oj.password}}\n未知：{{vault:does.not.exist}}";
        let res = hydrate_artifact_text(&entries, text);
        assert!(res.text.contains("姓名：张小明"));
        assert!(res.text.contains("学号：2024001234"));
        assert!(res.text.contains("密码：{{vault:site.oj.password}}"));
        assert!(!res.text.contains("P@ss"));
        assert!(res.text.contains("未知：{{vault:does.not.exist}}"));
        assert_eq!(res.expanded_keys, vec!["student.name", "student.id"]);
        assert_eq!(res.blocked_secrets, vec!["site.oj.password"]);
        assert_eq!(res.unknown_keys, vec!["does.not.exist"]);
    }

    #[test]
    fn redacts_raw_base64_urlencoded_secrets_and_long_profiles() {
        let entries = sample_entries();
        let raw_pw = "P@ss\"word\\123!";
        let b64_pw = B64.encode(raw_pw.as_bytes());
        let url_pw = percent_encode(raw_pw, true);
        let output = format!(
            "stdout: user=张小明 id=2024001234 grade=A raw={raw_pw} b64={b64_pw} url={url_pw}"
        );
        let redacted = redact_text(&entries, &output);
        assert!(!redacted.contains(raw_pw));
        assert!(!redacted.contains(&b64_pw));
        assert!(!redacted.contains(&url_pw));
        assert!(!redacted.contains("张小明"));
        assert!(!redacted.contains("2024001234"));
        // 短 profile 值 "A" 不被误伤
        assert!(redacted.contains("grade=A"));
        assert!(redacted.contains("user={{vault:student.name}}"));
        assert!(redacted.contains("id={{vault:student.id}}"));
        assert_eq!(
            redacted
                .matches("[REDACTED:{{vault:site.oj.password}}]")
                .count(),
            3
        );
    }
}
