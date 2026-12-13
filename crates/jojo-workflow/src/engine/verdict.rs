//! reviewer 节点 `VERDICT: PASS|REVISE` 判定协议解析。

use regex::Regex;

/// 编译 `VERDICT: PASS|REVISE` 判定行正则。
pub(super) fn compile_verdict_regex() -> Regex {
    Regex::new(r"(?m)^\s*VERDICT:\s*(PASS|REVISE)(?::\s*(.+))?\s*$").expect("VERDICT 正则编译失败")
}

/// 从 reviewer 回复文本提取打回原因（`Some` = 需要打回，`None` = 通过或无判定行）。
pub(super) fn extract_verdict(re: &Regex, text: &str) -> Option<String> {
    let caps = re.captures(text)?;
    if caps.get(1)?.as_str() == "REVISE" {
        Some(
            caps.get(2)
                .map(|m| m.as_str().to_string())
                .unwrap_or_else(|| "未说明原因".into()),
        )
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_extraction() {
        let re = compile_verdict_regex();
        assert_eq!(extract_verdict(&re, "一切正常\nVERDICT: PASS"), None);
        assert_eq!(
            extract_verdict(&re, "有问题\nVERDICT: REVISE: 缺引用"),
            Some("缺引用".into())
        );
        assert_eq!(
            extract_verdict(&re, "VERDICT: REVISE"),
            Some("未说明原因".into())
        );
        assert_eq!(extract_verdict(&re, "没有判定行"), None);
        // 大小写敏感：协议要求大写
        assert_eq!(extract_verdict(&re, "verdict: pass"), None);
    }
}
