//! 任务详情"关联"区的数据:读仓库、按工作时段与提交说明认定归属。阻塞调用,在后台线程跑。

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytegit::{GitErrorKind, Repo, StatusOptions};
use dozer_model::WorkInterval;
use dozer_panel_todo::links::{CommitFacts, DetailLinks, LinkedCommit, LinkedSession, classify};

/// 一次最多看多少条提交。
pub(super) const MAX_COMMITS: usize = 500;

/// 提交时间只有秒精度:比较前把毫秒时间降到整秒,同一秒内的提交不被漏掉。
pub(super) fn floor_to_second(ms: u64) -> u64 {
    ms / 1000 * 1000
}

pub(super) fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(crate) struct LinkQuery {
    pub todo_id: i64,
    pub created_ms: u64,
    pub intervals: Vec<WorkInterval>,
    pub now_ms: u64,
    /// 任务处于进行中或待验收时才报未提交文件数。
    pub want_uncommitted: bool,
}

pub(crate) fn collect(dir: &Path, query: LinkQuery) -> DetailLinks {
    let mut links = DetailLinks {
        sessions: query
            .intervals
            .iter()
            .map(|i| LinkedSession {
                agent: i.agent.clone().unwrap_or_else(|| "external".into()),
                started_ms: i.started_ms,
                ended_ms: i.ended_ms,
                conversation_id: i.conversation_id.clone(),
            })
            .collect(),
        ..Default::default()
    };
    // 不是仓库(或目录已移走):只显示会话,不算错误。
    let Ok(repo) = Repo::discover_workdir(dir) else {
        return links;
    };
    if query.want_uncommitted {
        match repo.status(StatusOptions::default()) {
            Ok(entries) => links.uncommitted = Some(entries.len()),
            Err(e) => links.error = Some(e.message().to_string()),
        }
    }
    let created_ms = floor_to_second(query.created_ms);
    let since = UNIX_EPOCH + Duration::from_millis(created_ms);
    let commits = match repo.log_local_branches(since, MAX_COMMITS) {
        Ok(commits) => commits,
        Err(e) if e.kind() == GitErrorKind::NoCommits => return links,
        Err(e) => {
            links.error = Some(e.message().to_string());
            return links;
        }
    };
    let facts = commits
        .iter()
        .map(|c| CommitFacts {
            sha: c.id.to_hex(),
            summary: c.summary.clone(),
            message: c.message.clone(),
            time_ms: millis(c.time),
        })
        .collect();
    let intervals: Vec<WorkInterval> = query
        .intervals
        .iter()
        .map(|i| WorkInterval {
            started_ms: floor_to_second(i.started_ms),
            ..i.clone()
        })
        .collect();
    let found = classify(query.todo_id, created_ms, &intervals, query.now_ms, facts);
    // 只对命中的提交数文件。
    let linked = |facts: Vec<CommitFacts>| -> Vec<LinkedCommit> {
        facts
            .into_iter()
            .filter_map(|fact| {
                let id = fact.sha.parse().ok()?;
                Some(LinkedCommit {
                    short: fact.sha.chars().take(7).collect(),
                    files: repo.commit_files(id).map_or(0, |files| files.len()),
                    sha: fact.sha,
                    summary: fact.summary,
                })
            })
            .collect()
    };
    links.confirmed = linked(found.confirmed);
    links.possible = linked(found.possible);
    links
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytegit::testutil::TempRepo;

    fn query(intervals: Vec<WorkInterval>) -> LinkQuery {
        LinkQuery {
            todo_id: 7,
            // 秒内的毫秒:同一秒的提交仍要算上。
            created_ms: 100_000_500,
            intervals,
            now_ms: 200_000_000,
            want_uncommitted: true,
        }
    }

    fn interval() -> WorkInterval {
        WorkInterval {
            session_id: Some("s".into()),
            agent: Some("claude".into()),
            conversation_id: None,
            started_ms: 100_000_900,
            ended_ms: None,
        }
    }

    #[test]
    fn separates_tagged_and_window_commits_across_branches() {
        let t = TempRepo::new();
        t.commit_file_at("old.txt", "x", "todo #7 before the task existed", 99_000);
        t.commit_file_at("a.txt", "a", "feat (todo #7)", 100_000);
        t.branch("other").checkout("other");
        t.commit_file_at("b.txt", "b", "untagged in window", 100_001);
        t.checkout("main");
        t.write_untracked("dirty.txt", "d");

        let links = collect(t.path(), query(vec![interval()]));
        let summaries = |commits: &[LinkedCommit]| -> Vec<String> {
            commits.iter().map(|c| c.summary.clone()).collect()
        };
        assert_eq!(summaries(&links.confirmed), ["feat (todo #7)"]);
        assert_eq!(summaries(&links.possible), ["untagged in window"]);
        assert_eq!(links.confirmed[0].files, 1);
        assert_eq!(links.confirmed[0].short.len(), 7);
        assert_eq!(links.uncommitted, Some(1));
        assert_eq!(links.sessions[0].agent, "claude");
        assert_eq!(links.error, None);
    }

    #[test]
    fn an_empty_repo_or_a_plain_directory_is_not_an_error() {
        let t = TempRepo::new();
        let empty = collect(t.path(), query(Vec::new()));
        assert_eq!((empty.error, empty.confirmed.len()), (None, 0));
        let gone = collect(Path::new("/definitely/not/here"), query(vec![interval()]));
        assert_eq!(gone.error, None);
        assert_eq!(gone.sessions.len(), 1);
    }
}
