/// 总结正文显示前的整理:模型常把编号项写在同一行(`1. …。2. …`),渲染器
/// 认不出列表,这里在接续的编号前补换行。
pub fn break_numbered_items(text: &str) -> String {
    let mut starts = Vec::new();
    let mut next = 1u32;
    let mut from = 0;
    loop {
        let marker = format!("{next}. ");
        let Some(found) = text[from..].find(&marker) else {
            break;
        };
        let at = from + found;
        from = at + marker.len();
        let before = text[..at].trim_end_matches(' ').chars().next_back();
        // 第 1 项可以跟在引导语的冒号后面;后续项必须跟在一句话结束处。
        let follows = match before {
            None => true,
            Some('\n' | '。' | '；' | ';' | '！' | '!' | '？' | '?') => true,
            Some('：' | ':') => next == 1,
            // 半角句点可能是版本号的一部分(`v0.4.1. `),不能用来起头。
            Some('.') => next > 1,
            Some(_) => false,
        };
        if follows {
            starts.push(at);
            next += 1;
        }
    }
    // 只有一项算不上列表。
    if starts.len() < 2 {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + starts.len());
    let mut copied = 0;
    for at in starts {
        out.push_str(&text[copied..at]);
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        copied = at;
    }
    out.push_str(&text[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_numbered_items_get_their_own_lines() {
        assert_eq!(
            break_numbered_items("1. 结论：可行。2. 分歧：有；3. 待办：无。"),
            "1. 结论：可行。\n2. 分歧：有；\n3. 待办：无。"
        );
        assert_eq!(
            break_numbered_items("要点如下：1. Done. 2. Pending."),
            "要点如下：\n1. Done. \n2. Pending."
        );
    }

    #[test]
    fn other_numbers_are_left_alone() {
        for text in [
            "版本是 2. 不是列表。",
            "耗时 1.5 秒,见第 2. 节",
            "只有一项:。1. 甲",
            "1. 甲\n2. 乙",
            "升级到 v0.4.1. 2. 之后",
            "",
        ] {
            assert_eq!(break_numbered_items(text), text, "{text}");
        }
    }
}
