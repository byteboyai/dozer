//! 提交归属哪条任务:纯函数,打开任务详情时现算(不落库提交号,rebase 后无需修补)。

use dozer_model::WorkInterval;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitFacts {
    pub sha: String,
    pub summary: String,
    pub message: String,
    pub time_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Classified {
    /// 提交说明里写了这条任务的编号。
    pub confirmed: Vec<CommitFacts>,
    /// 没写任何编号、但落在这条任务的某个工作时段里:可能无关。
    pub possible: Vec<CommitFacts>,
}

/// 提交说明里的 `todo #N`(不分大小写,`#` 前可有空白)。不带 `todo` 的 `#N`
/// 是 PR/issue 编号,不算。
pub fn todo_tags(message: &str) -> Vec<i64> {
    let lower = message.to_ascii_lowercase();
    lower
        .match_indices("todo")
        .filter(|(at, _)| {
            !lower[..*at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric())
        })
        .filter_map(|(at, word)| {
            let digits = lower[at + word.len()..].trim_start().strip_prefix('#')?;
            let end = digits
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(digits.len());
            digits[..end].parse().ok()
        })
        .collect()
}

pub fn classify(
    todo_id: i64,
    created_ms: u64,
    intervals: &[WorkInterval],
    now_ms: u64,
    commits: Vec<CommitFacts>,
) -> Classified {
    let mut out = Classified::default();
    for commit in commits {
        let tags = todo_tags(&commit.message);
        if tags.contains(&todo_id) && commit.time_ms >= created_ms {
            out.confirmed.push(commit);
        } else if tags.is_empty()
            && intervals.iter().any(|interval| {
                (interval.started_ms..=interval.ended_ms.unwrap_or(now_ms))
                    .contains(&commit.time_ms)
            })
        {
            out.possible.push(commit);
        }
    }
    out
}

/// 详情弹窗里"关联"区的一个提交。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LinkedCommit {
    pub sha: String,
    pub short: String,
    pub summary: String,
    pub files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LinkedSession {
    pub agent: String,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    /// 没有对话记录时不给"打开"。
    pub conversation_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct DetailLinks {
    pub sessions: Vec<LinkedSession>,
    pub confirmed: Vec<LinkedCommit>,
    pub possible: Vec<LinkedCommit>,
    /// 仓库当前未提交的文件数;只在进行中 / 待验收时给,不声称属于本任务。
    pub uncommitted: Option<usize>,
    pub error: Option<String>,
}

impl DetailLinks {
    /// 没有任何可显示的内容(整个区域不出现)。
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
            && self.confirmed.is_empty()
            && self.possible.is_empty()
            && self.uncommitted.is_none_or(|n| n == 0)
            && self.error.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(sha: &str, message: &str, time_ms: u64) -> CommitFacts {
        CommitFacts {
            sha: sha.into(),
            summary: message.into(),
            message: message.into(),
            time_ms,
        }
    }

    fn interval(started_ms: u64, ended_ms: Option<u64>) -> WorkInterval {
        WorkInterval {
            session_id: None,
            agent: None,
            conversation_id: None,
            started_ms,
            ended_ms,
        }
    }

    fn shas(commits: &[CommitFacts]) -> Vec<&str> {
        commits.iter().map(|c| c.sha.as_str()).collect()
    }

    #[test]
    fn tags_require_the_todo_word() {
        assert_eq!(todo_tags("fix: x (todo #385)"), vec![385]);
        assert_eq!(todo_tags("Todo #1, todo#2"), vec![1, 2]);
        assert_eq!(todo_tags("PR #385, see #385"), Vec::<i64>::new());
        assert_eq!(todo_tags("todo #3850"), vec![3850]);
        assert_eq!(todo_tags("mytodo #5 todo # todo #x"), Vec::<i64>::new());
    }

    #[test]
    fn tagged_commit_is_confirmed_even_outside_intervals() {
        let found = classify(385, 100, &[], 900, vec![commit("a", "todo #385", 500)]);
        assert_eq!(shas(&found.confirmed), ["a"]);
    }

    /// 别的机器上的 `todo #12` 早于本机任务 12 的创建时间,不是这一条。
    #[test]
    fn tag_older_than_task_is_ignored_entirely() {
        let found = classify(
            12,
            1_000,
            &[interval(0, None)],
            5_000,
            vec![commit("old", "todo #12", 999)],
        );
        assert_eq!(found, Classified::default());
    }

    #[test]
    fn untagged_commit_inside_an_interval_is_possible_including_the_ends() {
        let commits = vec![
            commit("before", "x", 99),
            commit("start", "x", 100),
            commit("end", "x", 200),
            commit("between", "x", 250),
            commit("open", "x", 400),
        ];
        let intervals = [interval(100, Some(200)), interval(300, None)];
        let found = classify(1, 0, &intervals, 400, commits);
        assert_eq!(shas(&found.possible), ["start", "end", "open"]);
        assert!(found.confirmed.is_empty());
    }

    #[test]
    fn a_commit_tagged_for_another_task_is_never_possible() {
        let found = classify(
            1,
            0,
            &[interval(0, None)],
            900,
            vec![commit("other", "todo #2", 500)],
        );
        assert_eq!(found, Classified::default());
    }
}
