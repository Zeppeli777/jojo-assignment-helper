//! ReAct 工具执行的 Vault 脱敏与瞬态展开钩子。
//!
//! 隔离全部「零明文上云」安全边界：
//! 1. **策略预检**（[`inspect_tool_args`]）：在审批与执行前拦截未知 key 与越权通道；
//! 2. **审批目标标注**（[`annotate_approval_target`]）：仅追加敏感键名，绝不暴露明文；
//! 3. **瞬态展开**（[`hydrate_tool_args`]）：仅在真正调用工具前将占位符展开；
//! 4. **反向脱敏**（[`redact_tool_output`]）：把工具输出/报错中的明文强制替换为占位符或 `[REDACTED:...]`。

use serde_json::Value;

use crate::tool::ToolOutput;
use crate::vault::{HydrateChannel, InspectionReport, Vault};

/// 针对 `web_fetch` 展开 `url` 中的普通（profile）占位符以解析目标域名。
pub(crate) fn resolve_target_url(
    vault: Option<&Vault>,
    tool_name: &str,
    args: &Value,
) -> Option<String> {
    if !tool_name.eq_ignore_ascii_case("web_fetch") {
        return None;
    }
    let raw = args.get("url").and_then(|v| v.as_str())?;
    Some(match vault {
        Some(v) => v.hydrate_artifact_text(raw).text,
        None => raw.to_string(),
    })
}

/// 策略预检：校验参数中的 `{{vault:...}}` 占位符是否全部存在且允许在当前工具通道展开。
pub(crate) fn inspect_tool_args(
    vault: Option<&Vault>,
    tool_name: &str,
    args: &Value,
) -> Result<Option<InspectionReport>, ToolOutput> {
    let Some(vault) = vault else {
        return Ok(None);
    };
    let resolved_url = resolve_target_url(Some(vault), tool_name, args);
    let channel = HydrateChannel::Tool {
        name: tool_name,
        target_url: resolved_url.as_deref(),
    };
    vault
        .inspect_json(args, &channel)
        .map(Some)
        .map_err(|e| ToolOutput::error(e.to_string()))
}

/// 若参数包含 Secret 级变量，在审批目标字符串末尾附加敏感键名提示（绝不含明文）。
pub(crate) fn annotate_approval_target(target: &mut String, inspection: Option<&InspectionReport>) {
    if let Some(rep) = inspection
        && rep.has_secret()
    {
        target.push_str(&format!(" [注入敏感变量: {}]", rep.secret_keys.join(", ")));
    }
}

/// 执行前瞬态展开：仅在存在占位符时解析为真实值，否则原样透传参数。
pub(crate) fn hydrate_tool_args(
    vault: Option<&Vault>,
    tool_name: &str,
    args: Value,
    inspection: Option<&InspectionReport>,
) -> Result<Value, ToolOutput> {
    let Some(vault) = vault else {
        return Ok(args);
    };
    if !inspection.is_some_and(|r| r.has_placeholders()) {
        return Ok(args);
    }
    let resolved_url = resolve_target_url(Some(vault), tool_name, &args);
    let channel = HydrateChannel::Tool {
        name: tool_name,
        target_url: resolved_url.as_deref(),
    };
    vault
        .hydrate_json(&args, &channel)
        .map_err(|e| ToolOutput::error(e.to_string()))
}

/// 回流出口强制反向脱敏：确保工具输出与报错永远不把明文回喂给 LLM、事件总线或日志。
pub(crate) fn redact_tool_output(vault: Option<&Vault>, raw_output: ToolOutput) -> ToolOutput {
    match vault {
        Some(vault) => ToolOutput {
            content: vault.redact_text(&raw_output.content),
            is_error: raw_output.is_error,
        },
        None => raw_output,
    }
}
