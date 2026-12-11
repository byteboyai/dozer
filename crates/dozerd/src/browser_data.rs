//! Global domain seeds and project-scoped browser history in the application database.
use crate::bookmarks::BookmarkStore;
use anyhow::{Result, bail};
use dozer_core::sync::LockRecover;
use rusqlite::{Connection, params};

pub(crate) fn initialize(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS browser_common_domains (
            domain TEXT PRIMARY KEY, position INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS browser_history (
            project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            url TEXT NOT NULL, visited_ms INTEGER NOT NULL,
            PRIMARY KEY(project_id, url)
         );
         CREATE INDEX IF NOT EXISTS browser_history_recent ON browser_history(project_id, visited_ms DESC);
         CREATE TABLE IF NOT EXISTS browser_data_migrations (version INTEGER PRIMARY KEY);"
    )?;
    // ProjectStore connections predate foreign-key enforcement. A trigger also
    // removes history when those connections delete a project.
    if conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'projects')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        conn.execute_batch("CREATE TRIGGER IF NOT EXISTS browser_history_project_deleted
            AFTER DELETE ON projects BEGIN DELETE FROM browser_history WHERE project_id = OLD.id; END;")?;
    }
    // Seed exactly once, so subsequent user edits/removals remain intact.
    let tx = conn.unchecked_transaction()?;
    if tx.query_row(
        "SELECT COUNT(*) FROM browser_data_migrations WHERE version = 1",
        [],
        |r| r.get::<_, i64>(0),
    )? == 0
    {
        for (position, domain) in [
            "github.com",
            "google.com",
            "youtube.com",
            "baidu.com",
            "bilibili.com",
            "chatgpt.com",
            "stackoverflow.com",
            "wikipedia.org",
            "zhihu.com",
            "taobao.com",
            "jd.com",
            "qq.com",
            "weibo.com",
            "developer.mozilla.org",
            "docs.rs",
            "crates.io",
        ]
        .iter()
        .enumerate()
        {
            tx.execute(
                "INSERT OR IGNORE INTO browser_common_domains(domain, position) VALUES (?1, ?2)",
                params![domain, position],
            )?;
        }
        tx.execute(
            "INSERT INTO browser_data_migrations(version) VALUES (1)",
            [],
        )?;
    }
    tx.commit()?;
    Ok(())
}

impl BookmarkStore {
    pub fn list_browser_domains(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock_recover("browser_data.db");
        let mut stmt = conn.prepare(
            "SELECT domain FROM browser_common_domains ORDER BY position, domain LIMIT 500",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(dozer_services::query_budget::collect(
            rows,
            |url: &String| url.len(),
        )?)
    }

    pub fn list_browser_history(&self, project_id: i64) -> Result<Vec<String>> {
        let conn = self.conn.lock_recover("browser_data.db");
        let mut stmt = conn.prepare("SELECT url FROM browser_history WHERE project_id = ?1 ORDER BY visited_ms DESC, rowid DESC LIMIT 500")?;
        let rows = stmt.query_map([project_id], |r| r.get::<_, String>(0))?;
        Ok(dozer_services::query_budget::collect(
            rows,
            |url: &String| url.len(),
        )?)
    }

    pub fn record_browser_visit(&self, project_id: i64, url: &str) -> Result<()> {
        let rest = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"));
        let Some(rest) = rest else {
            bail!("Only HTTP(S) history is supported");
        };
        if url.len() > 8192
            || rest.is_empty()
            || rest.split('/').next().unwrap_or_default().contains('@')
        {
            bail!("Invalid browser history URL");
        }
        let conn = self.conn.lock_recover("browser_data.db");
        // Explicitly validate because older connections may not enable foreign keys.
        if !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)",
            [project_id],
            |r| r.get::<_, bool>(0),
        )? {
            bail!("Project does not exist");
        }
        let tx = conn.unchecked_transaction()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as i64;
        // Monotonic sequence preserves recency even for visits in the same millisecond.
        tx.execute("INSERT INTO browser_history(project_id, url, visited_ms)
            VALUES (?1, ?2, MAX(?3, COALESCE((SELECT MAX(visited_ms) + 1 FROM browser_history WHERE project_id = ?1), ?3)))
            ON CONFLICT(project_id, url) DO UPDATE SET visited_ms = excluded.visited_ms", params![project_id, url, now])?;
        tx.execute("DELETE FROM browser_history WHERE project_id = ?1 AND url NOT IN (
            SELECT url FROM browser_history WHERE project_id = ?1 ORDER BY visited_ms DESC LIMIT 500)", [project_id])?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database() -> (tempfile::TempDir, BookmarkStore) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dozer.db");
        let projects = crate::projects::ProjectStore::new(&path).unwrap();
        projects.open("/tmp/browser-project-a").unwrap();
        projects.open("/tmp/browser-project-b").unwrap();
        (dir, BookmarkStore::new(&path).unwrap())
    }

    #[test]
    fn global_domains_and_project_history_have_separate_scopes_and_persist() {
        let (dir, store) = database();
        let domains = store.list_browser_domains().unwrap();
        assert!(domains.contains(&"github.com".into()));
        store
            .record_browser_visit(1, "http://localhost:3000/one")
            .unwrap();
        store
            .record_browser_visit(2, "http://localhost:4000/two")
            .unwrap();
        store
            .record_browser_visit(1, "https://github.com/byteboyai")
            .unwrap();
        store
            .record_browser_visit(1, "http://localhost:3000/one")
            .unwrap();
        let first = store.list_browser_history(1).unwrap();
        assert_eq!(
            first,
            vec!["http://localhost:3000/one", "https://github.com/byteboyai"]
        );
        assert_eq!(
            store.list_browser_history(2).unwrap(),
            vec!["http://localhost:4000/two"]
        );
        assert_eq!(store.list_browser_domains().unwrap(), domains);
        drop(store);
        let reopened = BookmarkStore::new(&dir.path().join("dozer.db")).unwrap();
        assert_eq!(reopened.list_browser_history(1).unwrap(), first);
        assert_eq!(reopened.list_browser_domains().unwrap(), domains);
    }

    #[test]
    fn domain_seed_does_not_overwrite_global_edits_on_restart() {
        let (dir, store) = database();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "DELETE FROM browser_common_domains WHERE domain = 'github.com'",
                [],
            )
            .unwrap();
        drop(store);
        let store = BookmarkStore::new(&dir.path().join("dozer.db")).unwrap();
        assert!(
            !store
                .list_browser_domains()
                .unwrap()
                .contains(&"github.com".into())
        );
    }

    #[test]
    fn history_is_bounded_and_rejects_unknown_projects_and_private_schemes() {
        let (_dir, store) = database();
        for url in [
            "about:blank",
            "file:///tmp/a",
            "https://user:pass@example.com",
        ] {
            assert!(store.record_browser_visit(1, url).is_err());
        }
        assert!(
            store
                .record_browser_visit(999, "https://example.com")
                .is_err()
        );
        for i in 0..510 {
            store
                .record_browser_visit(1, &format!("https://example.com/{i}"))
                .unwrap();
        }
        let urls = store.list_browser_history(1).unwrap();
        assert_eq!(urls.len(), 500);
        assert_eq!(urls[0], "https://example.com/509");
        assert!(!urls.contains(&"https://example.com/0".into()));
    }
    #[test]
    fn deleting_project_removes_only_its_browser_history() {
        let (dir, store) = database();
        store
            .record_browser_visit(1, "https://project-one.com")
            .unwrap();
        store
            .record_browser_visit(2, "https://project-two.com")
            .unwrap();
        let projects = crate::projects::ProjectStore::new(&dir.path().join("dozer.db")).unwrap();
        projects.remove(1).unwrap();
        assert!(store.list_browser_history(1).unwrap().is_empty());
        assert_eq!(
            store.list_browser_history(2).unwrap(),
            vec!["https://project-two.com"]
        );
        assert!(!store.list_browser_domains().unwrap().is_empty());
    }
}
