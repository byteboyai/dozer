//! 任务详情"关联"区的数据:读仓库、按工作时段与提交说明认定归属。阻塞调用,在后台线程跑。

use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use bytegit::{CommitId, GitErrorKind, Repo, StatusOptions};
use dozer_model::links::{
    CommitFacts, MAX_COMMITS, ReviewedCommit, apply_reviews, classify, floor_to_second,
    is_self_review,
};
use dozer_model::{CommitReview, RequirementReview, TodoInfo, TodoWorkState, WorkInterval};
use dozer_services::TodoService;

use crate::links::{DetailLinks, LinkedCommit, LinkedSession, RequirementBlock, ReviewMark};

/// 提交改了几个文件。提交号决定内容,算过就记着;读失败不记。
fn file_count(repo: &Repo, id: CommitId, sha: &str) -> usize {
    static COUNTS: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Default::default);
    let cached = COUNTS.lock().ok().and_then(|c| c.get(sha).copied());
    if let Some(count) = cached {
        return count;
    }
    let Ok(files) = repo.commit_files(id) else {
        return 0;
    };
    if let Ok(mut counts) = COUNTS.lock() {
        counts.insert(sha.to_string(), files.len());
    }
    files.len()
}

pub struct LinkQuery {
    pub todo_id: i64,
    pub created_ms: u64,
    pub intervals: Vec<WorkInterval>,
    pub now_ms: u64,
    /// 任务处于进行中或待验收时才报未提交文件数。
    pub want_uncommitted: bool,
    /// 这条任务的 agent 复核结论。
    pub reviews: Vec<CommitReview>,
    /// 任务现在的正文。
    pub text: String,
    /// 这条任务的要求复核。
    pub requirement_reviews: Vec<RequirementReview>,
}

/// 拉齐三个查询并组装 [`LinkQuery`]。任一查询失败按"没有记录"处理——弹窗照常
/// 打开,只是少显示一块;`now_ms` 由宿主传入,口径与宿主其它计时一致。
pub async fn fetch_query(
    service: &dyn TodoService,
    project_id: i64,
    item: &TodoInfo,
    now_ms: u64,
) -> LinkQuery {
    let intervals = service
        .list_work_intervals(item.id)
        .await
        .unwrap_or_default();
    let reviews = service
        .list_commit_reviews(project_id, Some(item.id))
        .await
        .unwrap_or_default();
    let requirement_reviews = service
        .list_requirement_reviews(item.id)
        .await
        .unwrap_or_default();
    LinkQuery {
        todo_id: item.id,
        created_ms: item.created_ms,
        intervals,
        now_ms,
        want_uncommitted: !item.done
            && matches!(
                item.work_state,
                Some(TodoWorkState::InProgress | TodoWorkState::Review)
            ),
        reviews,
        text: item.text.clone(),
        requirement_reviews,
    }
}

fn requirement_blocks(reviews: &[RequirementReview], text: &str) -> Vec<RequirementBlock> {
    let mut blocks: Vec<RequirementBlock> = reviews
        .iter()
        .map(|r| RequirementBlock {
            agent: r.agent.clone(),
            self_review: r.self_review,
            created_ms: r.created_ms,
            new_changes: false,
            text_changed: r.task_text.trim() != text.trim(),
            items: r.items.clone(),
        })
        .collect();
    blocks.sort_by_key(|b| b.self_review);
    blocks
}

/// 现在算作本任务的提交里,有复核时没见过的。
fn mark_new_changes(links: &mut DetailLinks, reviews: &[RequirementReview]) {
    let owned: Vec<&str> = links
        .confirmed
        .iter()
        .chain(&links.reviewed)
        .map(|c| c.sha.as_str())
        .collect();
    for block in &mut links.requirement_reviews {
        block.new_changes = reviews
            .iter()
            .find(|r| r.self_review == block.self_review)
            .is_some_and(|r| owned.iter().any(|sha| !r.commits.iter().any(|c| c == sha)));
    }
}

pub fn collect(dir: &Path, query: LinkQuery) -> DetailLinks {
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
        requirement_reviews: requirement_blocks(&query.requirement_reviews, &query.text),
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
    // 不用 `since` 预筛:它按作者时间过滤,而归属按提交时间认定,改写过的提交
    // 会被漏掉。三处(任务详情、Git Log、MCP)口径一致。
    let commits = match repo.log_local_branches(UNIX_EPOCH, MAX_COMMITS) {
        Ok(commits) => commits,
        Err(e) if e.kind() == GitErrorKind::NoCommits => return links,
        Err(e) => {
            links.error = Some(e.message().to_string());
            return links;
        }
    };
    let facts: Vec<CommitFacts> = commits
        .iter()
        .map(|c| CommitFacts::new(c.id.to_hex(), c.summary.clone(), c.message.clone(), c.time))
        .filter(|c| c.time_ms >= created_ms)
        .collect();
    let found = classify(
        query.todo_id,
        created_ms,
        &query.intervals,
        query.now_ms,
        facts.clone(),
    );
    let grouped = apply_reviews(found, &facts, &query.reviews);
    // 只对命中的提交数文件。
    let linked = |entries: Vec<ReviewedCommit>| -> Vec<LinkedCommit> {
        entries
            .into_iter()
            .filter_map(|ReviewedCommit { commit, review }| {
                let id = commit.sha.parse().ok()?;
                Some(LinkedCommit {
                    short: commit.sha.chars().take(7).collect(),
                    files: file_count(&repo, id, &commit.sha),
                    sha: commit.sha,
                    summary: commit.summary,
                    review: review.map(|review| ReviewMark {
                        self_review: is_self_review(&review, &query.intervals),
                        belongs: review.belongs,
                        reason: review.reason,
                        agent: review.agent,
                    }),
                })
            })
            .collect()
    };
    links.confirmed = linked(grouped.confirmed);
    links.reviewed = linked(grouped.reviewed);
    links.possible = linked(grouped.possible);
    links.rejected = linked(grouped.rejected);
    mark_new_changes(&mut links, &query.requirement_reviews);
    links
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytegit::testutil::TempRepo;
    use dozer_model::{
        CategoryInfo, CategoryMoveDirection, CommitReview, RequirementItem, RequirementReview,
        RequirementVerdict, TodoInfo, TodoStoredStatus, TodoWorkState,
    };
    use dozer_services::{BoxFuture, ServiceError, ServiceErrorKind, TodoService};

    fn query(intervals: Vec<WorkInterval>) -> LinkQuery {
        LinkQuery {
            todo_id: 7,
            // 秒内的毫秒:同一秒的提交仍要算上。
            created_ms: 100_000_500,
            intervals,
            now_ms: 200_000_000,
            want_uncommitted: true,
            reviews: Vec::new(),
            text: "任务".into(),
            requirement_reviews: Vec::new(),
        }
    }

    fn requirement_review(self_review: bool, commits: &[&str], text: &str) -> RequirementReview {
        RequirementReview {
            todo_id: 7,
            self_review,
            items: vec![RequirementItem {
                requirement: "要点".into(),
                verdict: RequirementVerdict::Unmet,
                reason: "依据".into(),
            }],
            commits: commits.iter().map(|c| c.to_string()).collect(),
            task_text: text.into(),
            agent: "codex".into(),
            session_id: None,
            conversation_id: None,
            created_ms: 1,
        }
    }

    #[test]
    fn requirement_reviews_flag_later_commits_and_edited_text() {
        let t = TempRepo::new();
        t.commit_file_at("a.txt", "a", "feat (todo #7)", 100_000);
        t.commit_file_at("b.txt", "b", "more (todo #7)", 100_001);
        let tagged: Vec<String> = collect(t.path(), query(Vec::new()))
            .confirmed
            .iter()
            .map(|c| c.sha.clone())
            .collect();
        let flags = |commits: &[&str], text: &str, now: &str| {
            let mut q = query(Vec::new());
            q.text = now.into();
            q.requirement_reviews = vec![requirement_review(false, commits, text)];
            let block = &collect(t.path(), q).requirement_reviews[0];
            (block.new_changes, block.text_changed)
        };
        let all: Vec<&str> = tagged.iter().map(String::as_str).collect();
        assert_eq!(flags(&all[1..], "旧正文", "新正文"), (true, true));
        assert_eq!(flags(&all, "任务", "  任务\n\n"), (false, false));
    }

    #[test]
    fn requirement_reviews_show_without_a_repository() {
        let mut q = query(Vec::new());
        q.requirement_reviews = vec![requirement_review(false, &["x"], "任务")];
        let links = collect(Path::new("/definitely/not/here"), q);
        assert_eq!(links.requirement_reviews.len(), 1);
        assert!(!links.requirement_reviews[0].new_changes);
        assert!(!links.is_empty());
    }

    #[test]
    fn others_come_before_self_review_in_requirement_reviews() {
        let mut q = query(Vec::new());
        q.requirement_reviews = vec![
            requirement_review(true, &[], "任务"),
            requirement_review(false, &[], "任务"),
        ];
        let links = collect(Path::new("/definitely/not/here"), q);
        let order: Vec<bool> = links
            .requirement_reviews
            .iter()
            .map(|r| r.self_review)
            .collect();
        assert_eq!(order, [false, true]);
    }

    #[test]
    fn reviews_split_the_commit_groups() {
        let t = TempRepo::new();
        t.commit_file_at("a.txt", "a", "feat (todo #7)", 100_000);
        t.commit_file_at("b.txt", "b", "untagged", 100_001);
        t.commit_file_at("c.txt", "c", "unrelated work", 100_002);
        let shas: Vec<String> = collect(t.path(), query(vec![interval()]))
            .possible
            .iter()
            .map(|c| c.sha.clone())
            .collect();
        let tagged = collect(t.path(), query(Vec::new())).confirmed[0]
            .sha
            .clone();
        let review = |sha: &str, belongs| CommitReview {
            todo_id: 7,
            sha: sha.into(),
            belongs,
            reason: "because".into(),
            agent: "codex".into(),
            session_id: Some("s".into()),
            conversation_id: None,
            created_ms: 1,
        };
        let mut q = query(vec![interval()]);
        // 时间倒序:shas[0] 是最新的那个。
        q.reviews = vec![
            review(&shas[0], false),
            review(&shas[1], true),
            review(&tagged, false),
        ];
        let links = collect(t.path(), q);
        assert_eq!(links.confirmed[0].sha, tagged);
        assert!(!links.confirmed[0].review.as_ref().unwrap().belongs);
        assert_eq!(links.reviewed[0].sha, shas[1]);
        assert_eq!(links.rejected[0].sha, shas[0]);
        assert!(links.possible.is_empty());
        let mark = links.rejected[0].review.as_ref().unwrap();
        assert_eq!(
            (mark.agent.as_str(), mark.reason.as_str()),
            ("codex", "because")
        );
        assert!(mark.self_review, "会话 s 就是做过这条任务的会话");
        assert!(links.lists(&shas[0]) && links.lists(&shas[1]) && links.lists(&tagged));
        assert!(!links.lists("0000"));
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

    /// 改写过的提交:作者时间早于任务,提交时间晚于任务。按提交时间算。
    fn amend_at(dir: &Path, secs: i64) {
        let status = std::process::Command::new("git")
            .args(["commit", "-q", "--amend", "--no-edit"])
            .env("GIT_COMMITTER_DATE", format!("@{secs} +0000"))
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn a_reworded_commit_is_judged_by_its_commit_time() {
        let t = TempRepo::new();
        t.commit_file_at("a.txt", "a", "todo #7", 99_000);
        amend_at(t.path(), 100_002);
        assert_eq!(collect(t.path(), query(Vec::new())).confirmed.len(), 1);
    }

    // ---- fetch_query ----

    fn commit_review() -> CommitReview {
        CommitReview {
            todo_id: 7,
            sha: "a".into(),
            belongs: true,
            reason: "because".into(),
            agent: "codex".into(),
            session_id: Some("s".into()),
            conversation_id: None,
            created_ms: 1,
        }
    }

    fn item(done: bool, state: Option<TodoWorkState>) -> TodoInfo {
        let mut item: TodoInfo = serde_json::from_value(serde_json::json!({
            "id": 7, "project_id": 1, "text": "任务", "done": done, "rank": 0,
            "created_ms": 100_000_500, "completed_at_ms": null, "plan_date": null,
            "dispatch_session_id": null, "dispatch_at_ms": null,
        }))
        .unwrap();
        item.work_state = state;
        item
    }

    /// 三个查询要么各回一条记录,要么全部报错;其余方法用不到。
    struct FetchFake {
        fail: bool,
    }

    fn err() -> ServiceError {
        ServiceError::new(ServiceErrorKind::Protocol, "down")
    }

    impl TodoService for FetchFake {
        fn list_work_intervals(
            &self,
            _todo_id: i64,
        ) -> BoxFuture<'_, Result<Vec<WorkInterval>, ServiceError>> {
            let fail = self.fail;
            Box::pin(async move {
                if fail {
                    Err(err())
                } else {
                    Ok(vec![interval()])
                }
            })
        }
        fn list_commit_reviews(
            &self,
            _project_id: i64,
            _todo_id: Option<i64>,
        ) -> BoxFuture<'_, Result<Vec<CommitReview>, ServiceError>> {
            let fail = self.fail;
            Box::pin(async move {
                if fail {
                    Err(err())
                } else {
                    Ok(vec![commit_review()])
                }
            })
        }
        fn list_requirement_reviews(
            &self,
            _todo_id: i64,
        ) -> BoxFuture<'_, Result<Vec<RequirementReview>, ServiceError>> {
            let fail = self.fail;
            Box::pin(async move {
                if fail {
                    Err(err())
                } else {
                    Ok(vec![requirement_review(false, &[], "任务")])
                }
            })
        }
        fn list_todos(&self, _p: i64) -> BoxFuture<'_, Result<Vec<TodoInfo>, ServiceError>> {
            Box::pin(async { unreachable!() })
        }
        fn list_categories(
            &self,
            _p: i64,
        ) -> BoxFuture<'_, Result<Vec<CategoryInfo>, ServiceError>> {
            Box::pin(async { unreachable!() })
        }
        fn add_todo(&self, _p: i64, _t: String) -> BoxFuture<'_, Result<(), ServiceError>> {
            Box::pin(async { unreachable!() })
        }
        fn toggle_todo(&self, _i: i64, _d: bool) -> BoxFuture<'_, Result<(), ServiceError>> {
            Box::pin(async { unreachable!() })
        }
        fn edit_todo_text(&self, _i: i64, _t: String) -> BoxFuture<'_, Result<(), ServiceError>> {
            Box::pin(async { unreachable!() })
        }
        fn delete_todo(&self, _i: i64) -> BoxFuture<'_, Result<(), ServiceError>> {
            Box::pin(async { unreachable!() })
        }
        fn reorder_todo(
            &self,
            _i: i64,
            _a: Option<i64>,
        ) -> BoxFuture<'_, Result<(), ServiceError>> {
            Box::pin(async { unreachable!() })
        }
        fn set_todo_plan_date(
            &self,
            _i: i64,
            _d: Option<String>,
        ) -> BoxFuture<'_, Result<(), ServiceError>> {
            Box::pin(async { unreachable!() })
        }
        fn set_todo_status(
            &self,
            _i: i64,
            _s: TodoStoredStatus,
        ) -> BoxFuture<'_, Result<(), ServiceError>> {
            Box::pin(async { unreachable!() })
        }
        fn set_todo_category(
            &self,
            _i: i64,
            _c: Option<i64>,
        ) -> BoxFuture<'_, Result<(), ServiceError>> {
            Box::pin(async { unreachable!() })
        }
        fn add_category(
            &self,
            _p: i64,
            _par: Option<i64>,
            _n: String,
        ) -> BoxFuture<'_, Result<CategoryInfo, ServiceError>> {
            Box::pin(async { unreachable!() })
        }
        fn rename_category(&self, _i: i64, _n: String) -> BoxFuture<'_, Result<(), ServiceError>> {
            Box::pin(async { unreachable!() })
        }
        fn delete_category(&self, _i: i64) -> BoxFuture<'_, Result<(), ServiceError>> {
            Box::pin(async { unreachable!() })
        }
        fn reparent_category(
            &self,
            _i: i64,
            _p: Option<i64>,
        ) -> BoxFuture<'_, Result<(), ServiceError>> {
            Box::pin(async { unreachable!() })
        }
        fn move_category_sibling(
            &self,
            _i: i64,
            _d: CategoryMoveDirection,
        ) -> BoxFuture<'_, Result<(), ServiceError>> {
            Box::pin(async { unreachable!() })
        }
    }

    #[test]
    fn fetch_query_wants_uncommitted_only_while_in_progress_or_review() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let svc = FetchFake { fail: false };
        let want = |done: bool, state: Option<TodoWorkState>| {
            rt.block_on(fetch_query(&svc, 1, &item(done, state), 200_000_000))
                .want_uncommitted
        };
        assert!(want(false, Some(TodoWorkState::InProgress)));
        assert!(want(false, Some(TodoWorkState::Review)));
        assert!(!want(true, Some(TodoWorkState::Review)), "做完的不再报");
        assert!(!want(false, None));

        let q = rt.block_on(fetch_query(&svc, 1, &item(false, None), 200_000_000));
        assert_eq!(
            (q.todo_id, q.created_ms, q.now_ms),
            (7, 100_000_500, 200_000_000)
        );
        assert_eq!(q.text, "任务");
        assert_eq!(q.intervals.len(), 1);
        assert_eq!(q.reviews.len(), 1);
        assert_eq!(q.requirement_reviews.len(), 1);

        // 三个查询都报错不是失败:得到空集合,弹窗照常打开。
        let failing = FetchFake { fail: true };
        let q = rt.block_on(fetch_query(
            &failing,
            1,
            &item(false, Some(TodoWorkState::Review)),
            1,
        ));
        assert!(q.intervals.is_empty());
        assert!(q.reviews.is_empty());
        assert!(q.requirement_reviews.is_empty());
    }
}
