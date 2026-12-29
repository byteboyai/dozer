//! 查询历史:每项目一个文件,放在状态目录而不是项目目录。

use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub(crate) const HISTORY_LIMIT: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct HistoryEntry {
    pub at_ms: i64,
    pub source_name: String,
    pub ok: bool,
    pub sql: String,
}

pub(crate) fn history_path(project_id: i64) -> PathBuf {
    dozer_core::paths::state_dir()
        .join("db_query_history")
        .join(format!("{project_id}.json"))
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// 带口令的语句(建用户、改密码等)整条不记。
pub(crate) fn is_sensitive(sql: &str) -> bool {
    let words = sql
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    words.contains("password") || words.contains("identified by")
}

/// 读不到或损坏都按空历史处理。
pub(crate) fn load_history(path: &Path) -> Vec<HistoryEntry> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// 整份重写:先写 0600 的临时文件再改名。
fn write_history(path: &Path, entries: &[HistoryEntry]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("json.tmp");
    let _ = std::fs::remove_file(&temporary);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    file.write_all(&serde_json::to_vec(entries)?)?;
    std::fs::rename(&temporary, path)
}

/// 记一条,最新的在最前;敏感语句不记,与上一条相同的语句用新记录替换它。
pub(crate) fn push_history(path: &Path, entry: HistoryEntry) -> std::io::Result<()> {
    if is_sensitive(&entry.sql) {
        return Ok(());
    }
    let mut entries = load_history(path);
    if entries.first().is_some_and(|last| last.sql == entry.sql) {
        entries.remove(0);
    }
    entries.insert(0, entry);
    entries.truncate(HISTORY_LIMIT);
    write_history(path, &entries)
}

pub(crate) fn clear_history(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// “刚刚 / N 分钟前 / N 小时前 / N 天前”。
pub(crate) fn age_label(at_ms: i64, now_ms: i64, locale: &str) -> String {
    let minutes = (now_ms - at_ms).max(0) / 60_000;
    let (key, fallback, n) = match minutes {
        0 => return super::t("history.just_now", "Just now", locale),
        1..60 => ("history.minutes_ago", "{n} min ago", minutes),
        60..1440 => ("history.hours_ago", "{n} h ago", minutes / 60),
        _ => ("history.days_ago", "{n} d ago", minutes / 1440),
    };
    super::t_args(key, fallback, locale, &[("n", &n.to_string())])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(sql: &str) -> HistoryEntry {
        HistoryEntry {
            at_ms: 1,
            source_name: "s".into(),
            ok: true,
            sql: sql.into(),
        }
    }

    fn path() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h").join("1.json");
        (dir, path)
    }

    #[test]
    fn statements_that_carry_passwords_are_not_recorded() {
        assert!(is_sensitive("CREATE USER a IDENTIFIED\n  BY 'x'"));
        assert!(is_sensitive("alter role a with PASSWORD 'x'"));
        assert!(!is_sensitive("select 1"));
        let (_dir, path) = path();
        push_history(&path, entry("alter role a password 'x'")).unwrap();
        assert!(load_history(&path).is_empty());
    }

    #[test]
    fn newest_first_capped_and_without_consecutive_repeats() {
        let (_dir, path) = path();
        for n in 0..205 {
            push_history(&path, entry(&format!("select {n}"))).unwrap();
        }
        push_history(&path, entry("select 204")).unwrap();
        let history = load_history(&path);
        assert_eq!(history.len(), HISTORY_LIMIT);
        assert_eq!(history[0].sql, "select 204");
        assert_eq!(history[1].sql, "select 203");
    }

    #[test]
    fn rerunning_the_same_statement_keeps_the_newest_outcome() {
        let (_dir, path) = path();
        let mut failed = entry("select 1");
        failed.ok = false;
        push_history(&path, failed).unwrap();
        let mut again = entry("select 1");
        again.at_ms = 2;
        push_history(&path, again).unwrap();
        let history = load_history(&path);
        assert_eq!(history.len(), 1);
        assert_eq!((history[0].ok, history[0].at_ms), (true, 2));
    }

    #[test]
    fn a_damaged_file_reads_as_empty_and_is_overwritten() {
        let (_dir, path) = path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{oops").unwrap();
        assert!(load_history(&path).is_empty());
        push_history(&path, entry("select 1")).unwrap();
        assert_eq!(load_history(&path).len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private_and_clearing_removes_the_entries() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, path) = path();
        push_history(&path, entry("select 1")).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        clear_history(&path).unwrap();
        assert!(load_history(&path).is_empty());
        clear_history(&path).unwrap();
    }
}
