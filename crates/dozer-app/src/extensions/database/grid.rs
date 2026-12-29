//! 结果网格:排序、列宽、可见行。

use super::{DriverKind, quote_ident};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SortDir {
    Asc,
    Desc,
}

/// ORDER BY 框里的内容是否正是按这一列排序(列头点击写进去的那种)。
pub(crate) fn sort_of(kind: DriverKind, order_by: &str, column: &str) -> Option<SortDir> {
    let rest = order_by.trim().strip_prefix(&quote_ident(kind, column))?;
    match rest {
        " ASC" => Some(SortDir::Asc),
        " DESC" => Some(SortDir::Desc),
        _ => None,
    }
}

/// 点列头之后的 ORDER BY:无 → ASC → DESC → 无。
pub(crate) fn next_order_by(kind: DriverKind, order_by: &str, column: &str) -> String {
    let dir = match sort_of(kind, order_by, column) {
        None => "ASC",
        Some(SortDir::Asc) => "DESC",
        Some(SortDir::Desc) => return String::new(),
    };
    format!("{} {dir}", quote_ident(kind, column))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_clicks_cycle_through_the_sort_directions() {
        let k = DriverKind::Postgres;
        assert_eq!(next_order_by(k, "", "title"), "\"title\" ASC");
        assert_eq!(next_order_by(k, "\"title\" ASC", "title"), "\"title\" DESC");
        assert_eq!(next_order_by(k, "\"title\" DESC", "title"), "");
        assert_eq!(next_order_by(k, "id ASC, name", "title"), "\"title\" ASC");
        assert_eq!(sort_of(k, "\"title\" DESC", "title"), Some(SortDir::Desc));
    }
}
