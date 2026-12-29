//! SQL 编辑器的简单词法高亮,以及“执行哪一段”。

use std::ops::Range;

use iced_widget::core::text::Highlighter;
use iced_widget::core::text::highlighter::Format;
use iced_widget::text_editor::Content;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenKind {
    Keyword,
    Str,
    Number,
    Comment,
    Plain,
}

const KEYWORDS: &[&str] = &[
    "add",
    "all",
    "alter",
    "and",
    "as",
    "asc",
    "begin",
    "between",
    "by",
    "case",
    "cast",
    "check",
    "column",
    "commit",
    "constraint",
    "create",
    "cross",
    "database",
    "default",
    "delete",
    "desc",
    "distinct",
    "drop",
    "else",
    "end",
    "except",
    "exists",
    "explain",
    "false",
    "foreign",
    "from",
    "full",
    "group",
    "having",
    "if",
    "ilike",
    "in",
    "index",
    "inner",
    "insert",
    "intersect",
    "into",
    "is",
    "join",
    "key",
    "left",
    "like",
    "limit",
    "not",
    "null",
    "offset",
    "on",
    "or",
    "order",
    "outer",
    "over",
    "partition",
    "primary",
    "references",
    "returning",
    "right",
    "rollback",
    "select",
    "set",
    "show",
    "table",
    "then",
    "true",
    "truncate",
    "union",
    "unique",
    "update",
    "using",
    "values",
    "view",
    "when",
    "where",
    "with",
];

/// 把一行切成记号;`in_block_comment` 是上一行结束时是否还在 `/*` 里,
/// 返回值第二项是这一行结束时的同一状态。范围是字节下标。
pub(crate) fn tokenize(
    line: &str,
    in_block_comment: bool,
) -> (Vec<(Range<usize>, TokenKind)>, bool) {
    let bytes = line.as_bytes();
    let mut tokens = Vec::new();
    let mut at = 0;
    let mut open = in_block_comment;
    // 从 `from` 起找注释结尾;返回结束下标与注释是否仍未闭合。
    let close_comment = |from: usize| match line[from..].find("*/") {
        Some(found) => (from + found + 2, false),
        None => (line.len(), true),
    };
    if open {
        let (end, still) = close_comment(0);
        tokens.push((0..end, TokenKind::Comment));
        at = end;
        open = still;
    }
    while at < line.len() {
        let rest = &line[at..];
        let c = rest.chars().next().unwrap_or_default();
        let (end, kind) = if rest.starts_with("--") {
            (line.len(), TokenKind::Comment)
        } else if rest.starts_with("/*") {
            let (end, still) = close_comment(at + 2);
            open = still;
            (end, TokenKind::Comment)
        } else if c == '\'' {
            // `''` 是字符串里的一个引号。
            let mut end = at + 1;
            while end < bytes.len() {
                if bytes[end] == b'\'' {
                    if bytes.get(end + 1) == Some(&b'\'') {
                        end += 2;
                        continue;
                    }
                    end += 1;
                    break;
                }
                end += 1;
            }
            (end, TokenKind::Str)
        } else if c.is_alphanumeric() || c == '_' {
            let end = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
                .map_or(line.len(), |n| at + n);
            let word = &line[at..end];
            let kind = if c.is_ascii_digit() {
                TokenKind::Number
            } else if KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(word)) {
                TokenKind::Keyword
            } else {
                TokenKind::Plain
            };
            (end, kind)
        } else {
            (at + c.len_utf8(), TokenKind::Plain)
        };
        tokens.push((at..end, kind));
        at = end;
    }
    (tokens, open)
}

/// 逐行高亮;记着每一行开头是否在块注释里,改到哪行就从哪行重算。
pub(crate) struct SqlHighlighter {
    /// `open_at[i]`:第 i 行开头是否在块注释里。
    open_at: Vec<bool>,
    line: usize,
}

impl Highlighter for SqlHighlighter {
    type Settings = ();
    type Highlight = TokenKind;
    type Iterator<'a> = std::vec::IntoIter<(Range<usize>, TokenKind)>;

    fn new(_settings: &Self::Settings) -> Self {
        Self {
            open_at: vec![false],
            line: 0,
        }
    }

    fn update(&mut self, _new_settings: &Self::Settings) {}

    fn change_line(&mut self, line: usize) {
        self.line = self.line.min(line);
        self.open_at.truncate(self.line + 1);
    }

    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
        let open = self.open_at.get(self.line).copied().unwrap_or(false);
        let (tokens, open) = tokenize(line, open);
        self.line += 1;
        self.open_at.truncate(self.line);
        self.open_at.push(open);
        tokens.into_iter()
    }

    fn current_line(&self) -> usize {
        self.line
    }
}

pub(crate) fn token_format(
    kind: &TokenKind,
    _theme: &iced_widget::Theme,
) -> Format<iced_widget::core::Font> {
    let colors = byteui::theme::color::current();
    let color = match kind {
        TokenKind::Keyword => Some(colors.cyan),
        TokenKind::Str => Some(colors.green),
        TokenKind::Number => Some(colors.gold),
        TokenKind::Comment => Some(colors.dim),
        TokenKind::Plain => None,
    };
    Format { color, font: None }
}

/// 要执行的语句:有非空白选区就只执行选区,否则整段。
pub(crate) fn sql_to_run(content: &Content) -> String {
    content
        .selection()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| content.text())
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced_widget::text_editor::{Action, Content};

    fn kinds(line: &str, open: bool) -> (Vec<(&str, TokenKind)>, bool) {
        let (tokens, open) = tokenize(line, open);
        let tokens = tokens
            .into_iter()
            .filter(|(_, k)| *k != TokenKind::Plain)
            .map(|(r, k)| (&line[r], k))
            .collect();
        (tokens, open)
    }

    #[test]
    fn a_line_splits_into_keywords_strings_numbers_and_comments() {
        let (tokens, open) = kinds("select 'a--b', 12, col1 -- c", false);
        assert_eq!(
            tokens,
            [
                ("select", TokenKind::Keyword),
                ("'a--b'", TokenKind::Str),
                ("12", TokenKind::Number),
                ("-- c", TokenKind::Comment),
            ]
        );
        assert!(!open);
    }

    #[test]
    fn block_comments_carry_over_lines() {
        assert!(tokenize("/* x", false).1);
        let (tokens, open) = kinds("y */ FROM t", true);
        assert_eq!(
            tokens,
            [("y */", TokenKind::Comment), ("FROM", TokenKind::Keyword)]
        );
        assert!(!open);
    }

    #[test]
    fn unicode_and_unterminated_strings_do_not_panic() {
        let (tokens, _) = kinds("中文 '未闭合", false);
        assert_eq!(tokens, [("'未闭合", TokenKind::Str)]);
    }

    #[test]
    fn the_selection_runs_alone_and_no_selection_runs_everything() {
        let mut content = Content::with_text("select 1;\nselect 2;");
        assert_eq!(sql_to_run(&content).trim_end(), "select 1;\nselect 2;");
        content.perform(Action::SelectLine);
        assert_eq!(sql_to_run(&content).trim_end(), "select 1;");
        content.perform(Action::SelectAll);
        assert_eq!(sql_to_run(&content).trim_end(), "select 1;\nselect 2;");
    }
}
