#![cfg_attr(not(windows), allow(dead_code))]

/// UTF-16 文本选区匹配与消歧模块（对齐 macOS select_text 与 Windows EM_SETSEL / TextPattern 范围要求）

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMode {
    Text,
    CursorBefore,
    CursorAfter,
}

impl SelectionMode {
    pub fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw.unwrap_or("text") {
            "text" => Ok(Self::Text),
            "cursor_before" => Ok(Self::CursorBefore),
            "cursor_after" => Ok(Self::CursorAfter),
            other => Err(format!(
                "不支持的 selection_type: {other}（可选 text | cursor_before | cursor_after）"
            )),
        }
    }
}

/// 在 `full_text` 中查找 `target`（支持 `prefix` / `suffix` 消歧），返回 UTF-16 编码单元范围 `(start, end)`
pub fn find_utf16_selection_range(
    full_text: &str,
    target: &str,
    prefix: Option<&str>,
    suffix: Option<&str>,
    mode: SelectionMode,
) -> Result<(usize, usize), String> {
    if target.is_empty() {
        return Err("select_text 的 text 参数不能为空".to_string());
    }

    let pfx = prefix.unwrap_or("");
    let sfx = suffix.unwrap_or("");

    let byte_start = if !pfx.is_empty() || !sfx.is_empty() {
        let pattern = format!("{pfx}{target}{sfx}");
        let idx = full_text
            .find(&pattern)
            .ok_or_else(|| format!("未能在控件文本中找到匹配片段 \"{pattern}\""))?;
        idx + pfx.len()
    } else {
        full_text
            .find(target)
            .ok_or_else(|| format!("未能在控件文本中找到 \"{target}\""))?
    };

    let byte_end = byte_start + target.len();
    let utf16_start = full_text[..byte_start].encode_utf16().count();
    let utf16_len = full_text[byte_start..byte_end].encode_utf16().count();
    let utf16_end = utf16_start + utf16_len;

    Ok(match mode {
        SelectionMode::Text => (utf16_start, utf16_end),
        SelectionMode::CursorBefore => (utf16_start, utf16_start),
        SelectionMode::CursorAfter => (utf16_end, utf16_end),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_select_text_with_prefix_suffix_and_emoji() {
        let text = "😀 hello alpha and hello beta!";
        // "😀" 在 UTF-16 中占 2 个代理对代码单元 + 1 个空格 = 3
        let (s1, e1) = find_utf16_selection_range(
            text,
            "hello",
            Some("and "),
            Some(" beta"),
            SelectionMode::Text,
        )
        .unwrap();
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let selected = String::from_utf16(&utf16[s1..e1]).unwrap();
        assert_eq!(selected, "hello");
        assert!(s1 > 10);

        let (cb_s, cb_e) =
            find_utf16_selection_range(text, "hello", None, None, SelectionMode::CursorBefore)
                .unwrap();
        assert_eq!((cb_s, cb_e), (3, 3));

        let (ca_s, ca_e) =
            find_utf16_selection_range(text, "hello", None, None, SelectionMode::CursorAfter)
                .unwrap();
        assert_eq!((ca_s, ca_e), (8, 8));
    }
}
