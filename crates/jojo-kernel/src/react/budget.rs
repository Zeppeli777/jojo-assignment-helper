//! ReAct 上下文预算管理与消息压缩。
//!
//! 职责：
//! - 当消息总字符数超过预算时压缩较早的工具结果，保留最近若干条完整结果；
//! - 未超预算时原样返回，保持历史前缀字节不变以最大化 prompt cache 命中率；
//! - 在达到最后一步前追加收尾提示，引导模型收敛。

use std::collections::HashSet;

use jojo_llm::{Message, Role};

/// 单次 LLM 请求的默认消息字符预算。
pub const DEFAULT_CHAR_BUDGET: usize = 24_000;

/// 触发压缩时默认完整保留的最近工具输出条数。
pub const DEFAULT_KEEP_RECENT_TOOLS: usize = 2;

/// 为当前 Thinking 步骤准备上下文消息（先按预算压缩，末步附加收敛提示）。
pub(crate) fn prepare_turn_messages(
    messages: &[Message],
    is_last_step: bool,
    max_steps: usize,
    has_tools: bool,
) -> Vec<Message> {
    let mut compacted = compact_messages(messages, DEFAULT_CHAR_BUDGET, DEFAULT_KEEP_RECENT_TOOLS);
    if is_last_step && max_steps > 1 && has_tools {
        compacted.push(Message::user(
            "（已达最后一步，禁止再调用工具，请立即基于已有结果输出完整最终答复。）",
        ));
    }
    compacted
}

/// 当消息总字符数超过 `char_budget` 时，压缩较早的工具结果（保留最近 `keep_recent_tools` 条完整）。
///
/// 未超预算时原样返回，保证历史前缀字节不变以最大化 prompt cache 命中率。
pub fn compact_messages(
    messages: &[Message],
    char_budget: usize,
    keep_recent_tools: usize,
) -> Vec<Message> {
    let total_chars: usize = messages.iter().map(|m| m.content.chars().count()).sum();
    if total_chars <= char_budget {
        return messages.to_vec();
    }

    let tool_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == Role::Tool)
        .map(|(i, _)| i)
        .collect();
    let keep_from = tool_indices.len().saturating_sub(keep_recent_tools);
    let protected: HashSet<usize> = tool_indices[keep_from..].iter().copied().collect();

    messages
        .iter()
        .enumerate()
        .map(|(i, m)| {
            if m.role == Role::Tool && !protected.contains(&i) {
                let len = m.content.chars().count();
                if len > 500 {
                    let head: String = m.content.chars().take(250).collect();
                    let tail: String = m.content.chars().skip(len.saturating_sub(150)).collect();
                    let mut shrunk = m.clone();
                    shrunk.content = format!("{head}\n…[已压缩，原长 {len} 字符]\n{tail}");
                    return shrunk;
                }
            }
            m.clone()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_messages_only_shrinks_when_over_budget() {
        let msgs = vec![
            Message::user("hi"),
            Message::tool_result("c1", "x".repeat(1000)),
            Message::tool_result("c2", "y".repeat(1000)),
            Message::tool_result("c3", "z".repeat(1000)),
        ];
        // 预算足够 → 原样返回（保留 cache 前缀）
        let untouched = compact_messages(&msgs, 5000, 2);
        assert_eq!(untouched[1].content.len(), 1000);

        // 超预算 → 仅压缩较早的 c1，保留最近 2 条 (c2, c3)
        let shrunk = compact_messages(&msgs, 2500, 2);
        assert!(shrunk[1].content.contains("已压缩"));
        assert!(shrunk[1].content.chars().count() < 500);
        assert_eq!(shrunk[2].content.len(), 1000);
        assert_eq!(shrunk[3].content.len(), 1000);
    }
}
