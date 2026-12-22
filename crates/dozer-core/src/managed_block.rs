//! 在别人的文本文件里维护一段带首尾标记的受管块:只碰标记之间的内容,标记不
//! 成对时拒绝。纯字符串函数,不做文件读写。
//!
//! `upsert`/`remove` 按子串找标记(`dozer-mcp install` 的既有行为);正文里可能
//! 提到标记的文件,调用方要自己按整行定位(见 `dozerd::project_rules`)。

/// 一个完整的受管块(含首尾标记,以换行结尾)。`inner` 应以换行结尾。
pub fn block(begin: &str, end: &str, inner: &str) -> String {
    format!("{begin}\n{inner}{end}\n")
}

/// 标记的位置:`Ok(None)` = 没有受管块;`Ok(Some((开始, 结束)))` = 整块字节区间
/// (含结尾标记与其后的一个换行);`Err` = 标记残缺或次序不对,调用方不得改写。
fn find_block(text: &str, begin: &str, end: &str) -> Result<Option<(usize, usize)>, String> {
    match (text.find(begin), text.find(end)) {
        (None, None) => Ok(None),
        (Some(b), Some(e)) if b < e => {
            let mut stop = e + end.len();
            if text[stop..].starts_with('\n') {
                stop += 1;
            }
            Ok(Some((b, stop)))
        }
        _ => Err("规则文件里的 Dozer 标记不成对,拒绝改写".into()),
    }
}

/// 把 `block` 追加在文件末尾,与原文隔一个空行。
pub fn append(text: &str, block: &str) -> String {
    if text.trim().is_empty() {
        return block.to_string();
    }
    let sep = if text.ends_with("\n\n") {
        ""
    } else if text.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    format!("{text}{sep}{block}")
}

/// 写入或更新受管块:已有则原地替换,没有则追加在文件末尾(与原文隔一个空行)。
pub fn upsert(text: &str, begin: &str, end: &str, inner: &str) -> Result<String, String> {
    let found = find_block(text, begin, end)?;
    let block = block(begin, end, inner);
    Ok(match found {
        Some((b, e)) => format!("{}{}{}", &text[..b], block, &text[e..]),
        None => append(text, &block),
    })
}

/// 移除受管块以及它前面为它加的那个空行;没有受管块则原样返回。
pub fn remove(text: &str, begin: &str, end: &str) -> Result<String, String> {
    Ok(match find_block(text, begin, end)? {
        Some((b, e)) => {
            let head = &text[..b];
            let head = head.strip_suffix("\n\n").map_or(head, |h| {
                // 保留原文自己的结尾换行,只拿掉我们加的那个空行。
                &text[..h.len() + 1]
            });
            let mut tail = &text[e..];
            // 块在文件开头、后面紧跟同一产品的另一个块(标记以 `<!-- 产品:` 开头):
            // 两块间的空行也是我们加的。
            if let Some(colon) = begin.find(':')
                && head.is_empty()
                && tail
                    .strip_prefix('\n')
                    .is_some_and(|t| t.starts_with(&begin[..=colon]))
            {
                tail = &tail[1..];
            }
            format!("{head}{tail}")
        }
        None => text.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: &str = "<!-- dozer:x:begin -->";
    const E: &str = "<!-- dozer:x:end -->";

    #[test]
    fn upsert_then_remove_restores_the_text_and_replaces_in_place() {
        let once = upsert("top\n", B, E, "one\n").unwrap();
        assert_eq!(once, format!("top\n\n{B}\none\n{E}\n"));
        let twice = upsert(&format!("{once}tail"), B, E, "two\n").unwrap();
        assert_eq!(twice, format!("top\n\n{B}\ntwo\n{E}\ntail"));
        assert_eq!(remove(&once, B, E).unwrap(), "top\n");
    }

    #[test]
    fn unpaired_markers_are_refused() {
        assert!(upsert(&format!("{B}\n"), B, E, "x\n").is_err());
        assert!(remove(&format!("{E}\n{B}\n"), B, E).is_err());
    }
}
