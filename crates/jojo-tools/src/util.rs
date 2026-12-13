//! 共享小工具：输出截断、shell 输出转码、HTML 转文本。

/// 超长输出截断：保留头部，尾部附标记（LLM 需要知道「有省略」）。
pub fn truncate_with_marker(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    let kept: String = text.chars().take(max_chars).collect();
    format!("{kept}\n…[已截断，共 {total} 字符，仅显示前 {max_chars}]")
}

/// 头尾保留截断（保留约 40% 头部 + 60% 尾部）：适合编译/测试等关键报错在末尾的 shell 输出。
pub fn truncate_head_tail(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    let head_len = (max_chars * 2 / 5).max(1);
    let tail_len = max_chars.saturating_sub(head_len).max(1);
    let head: String = text.chars().take(head_len).collect();
    let tail: String = text.chars().skip(total.saturating_sub(tail_len)).collect();
    let omitted = total.saturating_sub(head_len + tail_len);
    format!("{head}\n…[中间省略 {omitted} 字符，共 {total} 字符]…\n{tail}")
}

/// 把 shell 子进程的原始输出字节转成字符串（PLAN.md M1-4：按 UTF-8 读取、工具层转码）。
///
/// Windows 上 PowerShell 5.1 管道输出是 UTF-16LE（无 BOM 时间歇性出现），
/// Git Bash 输出 UTF-8。这里按优先级探测：BOM → UTF-16 交替零字节特征 → UTF-8。
pub fn decode_shell_output(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return decode_utf16(&bytes[2..], true);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return decode_utf16(&bytes[2..], false);
    }
    if looks_like_utf16le(bytes) {
        return decode_utf16(bytes, true);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// ASCII 文本在 UTF-16LE 下呈「字符, 0x00」交替。
fn looks_like_utf16le(bytes: &[u8]) -> bool {
    if bytes.len() < 4 || !bytes.len().is_multiple_of(2) {
        return false;
    }
    let sampled = bytes.len().min(32);
    let (pairs, _) = bytes[..sampled].as_chunks::<2>();
    let zeros = pairs.iter().filter(|c| c[1] == 0).count();
    // 过半的高位字节是 0
    zeros * 2 >= pairs.len()
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let (units, _) = bytes.as_chunks::<2>();
    let units: Vec<u16> = units
        .iter()
        .map(|c| {
            if little_endian {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        })
        .collect();
    char::decode_utf16(units)
        .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// 粗粒度 HTML → 文本：去 script/style、剥标签、解实体、压空白。
/// 不追求保真，目标是让 LLM 能读（Q1 权衡：免引入 html2text 依赖）。
pub fn html_to_text(html: &str) -> String {
    // 1. 整块删掉 script / style
    let rest = strip_block(&strip_block(html, "script"), "style");
    // 2. 剥标签（标签边界补空格，防止相邻文本粘连）
    let mut out = String::with_capacity(rest.len());
    let mut in_tag = false;
    for ch in rest.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    // 3. 解实体 + 折叠连续空白
    collapse_whitespace(&decode_entities(&out))
}

/// 删除全部 `<tag ...>...</tag>` 块（大小写不敏感，循环到没有为止）。
fn strip_block(html: &str, tag: &str) -> String {
    let open = format!("<{tag}");
    let close = format!("</{tag}");
    let mut current = html.to_string();
    loop {
        let lower = current.to_ascii_lowercase();
        let Some(start) = lower.find(&open) else {
            break;
        };
        let Some(end_rel) = lower[start..].find(&close) else {
            break;
        };
        let end = start + end_rel + close.len();
        current = format!("{}{}", &current[..start], &current[end..]);
    }
    current
}

/// 基础 HTML 实体解码（搜索源解析也用）。
pub fn decode_entities(text: &str) -> String {
    text.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// 连续空白折叠为单个空格；保留换行结构（块级元素已被上面的处理变成空白）。
fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_was_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !last_was_space {
                out.push(if ch == '\n' { '\n' } else { ' ' });
            }
            last_was_space = true;
        } else {
            out.push(ch);
            last_was_space = false;
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_keeps_head_and_marks() {
        let short = truncate_with_marker("abc", 10);
        assert_eq!(short, "abc");
        let long = truncate_with_marker("abcdefghij", 4);
        assert!(long.starts_with("abcd"));
        assert!(long.contains("已截断"));
        assert!(long.contains("共 10 字符"));
    }

    #[test]
    fn truncate_counts_chars_not_bytes() {
        // 中文字符：按字符数截断，不截出半个字
        let long = truncate_with_marker("一二三四五六", 3);
        assert!(long.starts_with("一二三"));
        assert!(!long.starts_with("一二四"));
    }

    #[test]
    fn decode_utf8_passthrough() {
        assert_eq!(decode_shell_output("你好".as_bytes()), "你好");
    }

    #[test]
    fn decode_utf16le_with_bom() {
        let text = "hello 世界";
        let mut bytes = vec![0xFF, 0xFE];
        for u in text.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_shell_output(&bytes), text);
    }

    #[test]
    fn decode_utf16le_without_bom() {
        // PowerShell 5.1 管道输出的典型形态：无 BOM 的 UTF-16LE
        let text = "Directory: C:\\";
        let mut bytes = Vec::new();
        for u in text.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_shell_output(&bytes), text);
    }

    #[test]
    fn decode_invalid_utf8_is_lossy_not_panic() {
        let bytes = [0x66, 0x6F, 0x6F, 0xFF, 0xFE, 0x80];
        let out = decode_shell_output(&bytes);
        assert!(out.starts_with("foo"));
    }

    #[test]
    fn html_strips_tags_scripts_and_entities() {
        let html =
            "<html><body><script>var x=1;</script><h1>标题</h1><p>你好&nbsp;世界</p></body></html>";
        let text = html_to_text(html);
        assert!(!text.contains("var x"));
        assert!(!text.contains('<'));
        assert!(text.contains("标题"));
        assert!(text.contains("你好 世界"));
    }

    #[test]
    fn html_keeps_text_from_nested_tags() {
        let text = html_to_text("<div><b>粗体</b><i>斜体</i></div>");
        assert!(text.contains("粗体"));
        assert!(text.contains("斜体"));
    }

    #[test]
    fn html_style_block_removed() {
        let text = html_to_text("<style>.a{color:red}</style><p>内容</p>");
        assert!(!text.contains("color"));
        assert!(text.contains("内容"));
    }

    #[test]
    fn truncate_head_tail_keeps_both_ends_and_cjk_safe() {
        let short = truncate_head_tail("abc", 10);
        assert_eq!(short, "abc");

        let long = "头一二三四五六七八九十中间省略内容很多很多尾甲乙丙丁";
        let out = truncate_head_tail(long, 10);
        assert!(out.starts_with("头一二三"));
        assert!(out.contains("中间省略"));
        assert!(out.ends_with("尾甲乙丙丁"));
    }
}
