//! `get_todo_commits` / `submit_todo_commit_review` 读仓库的部分。阻塞调用,放后台线程。

use std::path::Path;
use std::time::UNIX_EPOCH;

use bytegit::{GitErrorKind, Repo};
use dozer_model::links::{
    CommitFacts, MAX_COMMITS, ReviewedCommit, apply_reviews, classify, floor_to_second,
};
use dozer_model::{CommitReview, WorkInterval};
use serde_json::{Value, json};

/// 每个提交最多列出多少个改动文件。
const MAX_FILES: usize = 50;
/// 一次最多列多少条提交、每条说明最多多少字:长时间段的任务能命中几百条。
const MAX_LISTED: usize = 50;
const MAX_MESSAGE_CHARS: usize = 2000;

/// 可以被复核的提交:本地分支、非合并、任务创建之后的最新 [`MAX_COMMITS`] 条。
pub(crate) fn candidates(dir: &Path, created_ms: u64) -> Result<Vec<CommitFacts>, String> {
    let repo = open(dir)?;
    // 不用 `since` 预筛:它按作者时间过滤,而归属按提交时间认定,改写过的提交
    // 会被漏掉。三处(任务详情、Git Log、MCP)口径一致。
    let commits = match repo.log_local_branches(UNIX_EPOCH, MAX_COMMITS) {
        Ok(commits) => commits,
        Err(e) if e.kind() == GitErrorKind::NoCommits => Vec::new(),
        Err(e) => return Err(format!("读取提交记录失败: {}", e.message())),
    };
    Ok(commits
        .into_iter()
        .map(|c| CommitFacts::new(c.id.to_hex(), c.summary, c.message, c.time))
        .filter(|c| c.time_ms >= floor_to_second(created_ms))
        .collect())
}

fn open(dir: &Path) -> Result<Repo, String> {
    Repo::discover_workdir(dir).map_err(|e| format!("打不开项目仓库: {}", e.message()))
}

pub(crate) struct TaskCommits {
    pub todo_id: i64,
    pub text: String,
    pub created_ms: u64,
    pub intervals: Vec<WorkInterval>,
    pub reviews: Vec<CommitReview>,
    pub now_ms: u64,
}

/// 现在算作本任务的提交号:说明里写了编号的,和复核认为属于的。项目不是 git 仓库时
/// 没有提交;其它读取失败要报给调用方,不能当成"没有提交"。
pub(crate) fn owned_commits(dir: &Path, task: TaskCommits) -> Result<Vec<String>, String> {
    if Repo::discover_workdir(dir).is_err_and(|e| e.kind() == GitErrorKind::NotARepo) {
        return Ok(Vec::new());
    }
    let grouped = group(&task, &candidates(dir, task.created_ms)?);
    Ok(grouped
        .confirmed
        .into_iter()
        .chain(grouped.reviewed)
        .map(|entry| entry.commit.sha)
        .collect())
}

fn group(task: &TaskCommits, commits: &[CommitFacts]) -> dozer_model::links::Reviewed {
    let found = classify(
        task.todo_id,
        task.created_ms,
        &task.intervals,
        task.now_ms,
        commits.to_vec(),
    );
    apply_reviews(found, commits, &task.reviews)
}

pub(crate) fn read(dir: &Path, task: TaskCommits) -> Result<Value, String> {
    let commits = candidates(dir, task.created_ms)?;
    let repo = open(dir)?;
    let grouped = group(&task, &commits);
    let mut entries: Vec<(&str, ReviewedCommit)> = [
        ("confirmed", grouped.confirmed),
        ("reviewed", grouped.reviewed),
        ("possible", grouped.possible),
        ("rejected", grouped.rejected),
    ]
    .into_iter()
    .flat_map(|(group, entries)| entries.into_iter().map(move |entry| (group, entry)))
    .collect();
    // 没复核过的排前面:超出上限时,写回复核后再取一次就能看到剩下的。
    entries.sort_by_key(|(_, entry)| entry.review.is_some());
    let total = entries.len();
    entries.truncate(MAX_LISTED);
    let mut listed = Vec::new();
    for (group, entry) in entries {
        let files: Vec<String> = entry
            .commit
            .sha
            .parse()
            .ok()
            .and_then(|id| repo.commit_files(id).ok())
            .unwrap_or_default()
            .iter()
            .take(MAX_FILES)
            .map(|f| f.path.to_string_lossy().into_owned())
            .collect();
        let review = entry
            .review
            .map(|r| json!({"belongs": r.belongs, "reason": r.reason, "agent": r.agent}));
        let mut message = entry.commit.message;
        let message_truncated = match message.char_indices().nth(MAX_MESSAGE_CHARS) {
            Some((at, _)) => {
                message.truncate(at);
                true
            }
            None => false,
        };
        listed.push(json!({
            "commit": entry.commit.sha,
            "summary": entry.commit.summary,
            "message": message,
            "message_truncated": message_truncated,
            "time_ms": entry.commit.time_ms,
            "files": files,
            "group": group,
            "review": review,
        }));
    }
    let intervals: Vec<Value> = task
        .intervals
        .iter()
        .map(|i| json!({"agent": i.agent, "started_ms": i.started_ms, "ended_ms": i.ended_ms}))
        .collect();
    Ok(json!({
        "task": {"id": task.todo_id, "text": task.text},
        "intervals": intervals,
        "total_commits": total,
        "truncated": total > listed.len(),
        "commits": listed,
    }))
}
