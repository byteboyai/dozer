//! 提交归属哪条任务:纯函数,显示时现算(不落库提交号,rebase 后无需修补)。
//! 面板与 `dozer-mcp` 共用,所以放在这里。

use std::collections::HashMap;

use std::time::{SystemTime, UNIX_EPOCH};

use crate::{CommitReview, TodoInfo, TodoWorkState, WorkInterval};

/// 一次最多看多少条提交。
pub const MAX_COMMITS: usize = 500;

/// 提交时间只有秒精度:比较前把毫秒时间降到整秒,同一秒内的提交不被漏掉。
pub fn floor_to_second(ms: u64) -> u64 {
    ms / 1000 * 1000
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitFacts {
    pub sha: String,
    pub summary: String,
    pub message: String,
    pub time_ms: u64,
}

impl CommitFacts {
    pub fn new(sha: String, summary: String, message: String, time: SystemTime) -> Self {
        Self {
            sha,
            summary,
            message,
            time_ms: time
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
        }
    }
}

/// 任务在界面上显示的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Suggested,
    Pending,
    InProgress,
    Review,
    Blocked,
    Done,
}

impl TaskState {
    /// 完成优先,其次建议,最后看 agent 设的工作状态。
    pub fn of(todo: &TodoInfo) -> Self {
        if todo.done {
            Self::Done
        } else if todo.paused {
            Self::Suggested
        } else {
            match todo.work_state {
                Some(TodoWorkState::InProgress) => Self::InProgress,
                Some(TodoWorkState::Review) => Self::Review,
                Some(TodoWorkState::Blocked) => Self::Blocked,
                None => Self::Pending,
            }
        }
    }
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

/// 时间落在任一时段内(含两端;未结束的时段到现在为止)。
fn during(intervals: &[WorkInterval], time_ms: u64, now_ms: u64) -> bool {
    intervals.iter().any(|interval| {
        (floor_to_second(interval.started_ms)..=interval.ended_ms.unwrap_or(now_ms))
            .contains(&time_ms)
    })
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
        if tags.contains(&todo_id) && commit.time_ms >= floor_to_second(created_ms) {
            out.confirmed.push(commit);
        } else if tags.is_empty() && during(intervals, commit.time_ms, now_ms) {
            out.possible.push(commit);
        }
    }
    out
}

/// [`tasks_by_commit`] 需要的任务信息。
#[derive(Debug, Clone)]
pub struct TaskFacts {
    pub todo_id: i64,
    pub created_ms: u64,
    pub intervals: Vec<WorkInterval>,
}

/// 一个提交命中的一条任务。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskHit {
    pub todo_id: i64,
    /// 只是时间落在时段内,可能无关。
    pub possible: bool,
}

/// [`classify`] 的反方向:每个提交属于哪些任务(Git Log 用)。规则必须与它一致
/// (有测试钉住)。没有命中任务的提交不出现;结果按任务编号升序。
pub fn tasks_by_commit(
    tasks: &[TaskFacts],
    commits: &[CommitFacts],
    now_ms: u64,
) -> HashMap<String, Vec<TaskHit>> {
    let mut out = HashMap::new();
    for commit in commits {
        let tags = todo_tags(&commit.message);
        let mut hits: Vec<TaskHit> = tasks
            .iter()
            .filter_map(|task| {
                let hit = |possible| TaskHit {
                    todo_id: task.todo_id,
                    possible,
                };
                if tags.contains(&task.todo_id)
                    && commit.time_ms >= floor_to_second(task.created_ms)
                {
                    Some(hit(false))
                } else if tags.is_empty() && during(&task.intervals, commit.time_ms, now_ms) {
                    Some(hit(true))
                } else {
                    None
                }
            })
            .collect();
        if !hits.is_empty() {
            hits.sort_by_key(|hit| hit.todo_id);
            out.insert(commit.sha.clone(), hits);
        }
    }
    out
}

/// 带复核结论的提交。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewedCommit {
    pub commit: CommitFacts,
    pub review: Option<CommitReview>,
}

/// 归属叠加复核结论后的分组;每组保持提交原有顺序。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reviewed {
    /// 说明里写了编号的;可能带 `belongs = false`,界面据此提醒。
    pub confirmed: Vec<ReviewedCommit>,
    /// 复核认为属于、但不在 `confirmed` 里的。
    pub reviewed: Vec<ReviewedCommit>,
    /// 还没复核的可能提交。
    pub possible: Vec<ReviewedCommit>,
    /// 原属可能、复核认为无关的。
    pub rejected: Vec<ReviewedCommit>,
}

/// `reviews` 只含这一条任务的结论;`commits` 是候选窗口内的全部提交,
/// 指向窗口外提交号的结论忽略。归属本身不因结论改变。
pub fn apply_reviews(
    found: Classified,
    commits: &[CommitFacts],
    reviews: &[CommitReview],
) -> Reviewed {
    let contains = |list: &[CommitFacts], sha: &str| list.iter().any(|c| c.sha == sha);
    let mut out = Reviewed::default();
    for commit in commits {
        let review = reviews.iter().find(|r| r.sha == commit.sha).cloned();
        let belongs = review.as_ref().map(|r| r.belongs);
        let group = if contains(&found.confirmed, &commit.sha) {
            &mut out.confirmed
        } else {
            let possible = contains(&found.possible, &commit.sha);
            match belongs {
                Some(true) => &mut out.reviewed,
                Some(false) if possible => &mut out.rejected,
                None if possible => &mut out.possible,
                _ => continue,
            }
        };
        group.push(ReviewedCommit {
            commit: commit.clone(),
            review,
        });
    }
    out
}

/// 复核会话就是做过这条任务的会话。
pub fn is_self_review(review: &CommitReview, intervals: &[WorkInterval]) -> bool {
    is_self_reviewer(
        &Reviewing {
            agent: &review.agent,
            session_id: review.session_id.as_deref(),
            conversation_id: review.conversation_id.as_deref(),
            at_ms: review.created_ms,
        },
        intervals,
    )
}

/// 判断自评要看的复核者身份。
pub struct Reviewing<'a> {
    pub agent: &'a str,
    pub session_id: Option<&'a str>,
    pub conversation_id: Option<&'a str>,
    /// 复核的时间:之后才开始的时段不参与判断"别人干过"。
    pub at_ms: u64,
}

/// 提交复核与要求复核共用的自评规则:复核会话做过这条任务就算自评;但面板派发的
/// 会话在开跑前就记了时段(会话号换 agent 后还会复用),所以它复核时,只要别的
/// agent 在这条任务上干过活,就按他人算。
pub fn is_self_reviewer(reviewer: &Reviewing<'_>, intervals: &[WorkInterval]) -> bool {
    let dispatched_after_others = reviewer.session_id.is_some_and(is_dispatch_session)
        && intervals.iter().any(|i| {
            i.started_ms <= reviewer.at_ms
                && i.agent.as_deref().is_some_and(|a| a != reviewer.agent)
        });
    !dispatched_after_others
        && is_own_session(reviewer.session_id, reviewer.conversation_id, intervals)
}

/// 面板派发会话 id 的前缀。
pub const DISPATCH_SESSION_PREFIX: &str = "task-";

pub fn is_dispatch_session(session_id: &str) -> bool {
    session_id.starts_with(DISPATCH_SESSION_PREFIX)
}

/// 这个会话(或对话)出现在任务的工作时段里。
pub fn is_own_session(
    session_id: Option<&str>,
    conversation_id: Option<&str>,
    intervals: &[WorkInterval],
) -> bool {
    let same =
        |mine: Option<&str>, theirs: &Option<String>| mine.is_some() && mine == theirs.as_deref();
    intervals
        .iter()
        .any(|i| same(session_id, &i.session_id) || same(conversation_id, &i.conversation_id))
}

/// 任务正文的首个非空行,去掉行首的标题/列表符号和行内的加粗、反引号。
pub fn task_title(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    line.trim_start_matches('#')
        .trim_start()
        .trim_start_matches("- ")
        .replace("**", "")
        .replace('`', "")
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
            commit("before", "x", 99_000),
            commit("start", "x", 100_000),
            commit("end", "x", 200_000),
            commit("between", "x", 250_000),
            commit("open", "x", 400_000),
        ];
        let intervals = [interval(100_000, Some(200_000)), interval(300_000, None)];
        let found = classify(1, 0, &intervals, 400_000, commits);
        assert_eq!(shas(&found.possible), ["start", "end", "open"]);
        assert!(found.confirmed.is_empty());
    }

    /// 提交时间只有秒精度:同一秒里先开工后提交,不能因为毫秒被漏掉。
    #[test]
    fn a_commit_in_the_same_second_as_the_start_counts() {
        let found = classify(
            1,
            5_400,
            &[interval(5_600, None)],
            9_000,
            vec![
                commit("window", "x", 5_000),
                commit("tagged", "todo #1", 5_000),
            ],
        );
        assert_eq!(shas(&found.possible), ["window"]);
        assert_eq!(shas(&found.confirmed), ["tagged"]);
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

    fn task(todo_id: i64, created_ms: u64, intervals: Vec<WorkInterval>) -> TaskFacts {
        TaskFacts {
            todo_id,
            created_ms,
            intervals,
        }
    }

    #[test]
    fn map_agrees_with_classify() {
        let tasks = [
            task(1, 0, vec![interval(100, Some(400))]),
            task(2, 0, vec![interval(300, None)]),
            task(3, 500, vec![interval(100, None)]),
        ];
        let commits = vec![
            commit("one", "todo #1", 150),
            commit("two", "todo #1 todo #2", 350),
            commit("gone", "todo #99", 350),
            commit("inside", "x", 350),
            commit("outside", "x", 50),
            commit("early", "todo #3", 499),
        ];
        let map = tasks_by_commit(&tasks, &commits, 1_000);
        for t in &tasks {
            let found = classify(
                t.todo_id,
                t.created_ms,
                &t.intervals,
                1_000,
                commits.clone(),
            );
            for (possible, expected) in [(false, &found.confirmed), (true, &found.possible)] {
                let mut got: Vec<&str> = map
                    .iter()
                    .filter(|(_, hits)| {
                        hits.contains(&TaskHit {
                            todo_id: t.todo_id,
                            possible,
                        })
                    })
                    .map(|(sha, _)| sha.as_str())
                    .collect();
                got.sort_unstable();
                let mut want = shas(expected);
                want.sort_unstable();
                assert_eq!(got, want, "task {} possible {possible}", t.todo_id);
            }
        }
        let ids: Vec<i64> = map["inside"].iter().map(|h| h.todo_id).collect();
        assert_eq!(ids, [1, 2, 3], "升序");
    }

    #[test]
    fn unknown_task_number_marks_nothing() {
        let tasks = [task(1, 0, vec![interval(0, None)])];
        let map = tasks_by_commit(&tasks, &[commit("a", "todo #99", 10)], 100);
        assert!(map.is_empty());
    }

    #[test]
    fn title_strips_markdown() {
        assert_eq!(task_title("\n**修 `x` 的问题**\n- 细节"), "修 x 的问题");
        assert_eq!(task_title("## 标题"), "标题");
        assert_eq!(task_title("- 条目"), "条目");
        assert_eq!(task_title("  "), "");
    }

    fn review(sha: &str, belongs: bool) -> CommitReview {
        CommitReview {
            todo_id: 1,
            sha: sha.into(),
            belongs,
            reason: "r".into(),
            agent: "codex".into(),
            session_id: Some("s".into()),
            conversation_id: Some("c".into()),
            created_ms: 1,
        }
    }

    /// 面板派发的会话在开跑前就记了时段,光看"会话做没做过"分不出复核者。
    #[test]
    fn a_dispatched_review_after_another_agents_work_is_not_self() {
        let worked = |session: &str, agent: &str, started_ms| WorkInterval {
            session_id: Some(session.into()),
            agent: Some(agent.into()),
            ..interval(started_ms, None)
        };
        let mine = CommitReview {
            session_id: Some("task-1-9".into()),
            conversation_id: Some("task-1-9".into()),
            created_ms: 10,
            ..review("a", true)
        };
        let dispatched = worked("task-1-9", "codex", 5);
        assert!(is_self_review(&mine, std::slice::from_ref(&dispatched)));
        assert!(!is_self_review(
            &mine,
            &[worked("s1", "claude", 1), dispatched.clone()]
        ));
        // 复核之后别的 agent 才接手,不改变这次复核的身份。
        assert!(is_self_review(
            &mine,
            &[dispatched, worked("s2", "claude", 11)]
        ));
    }

    fn reviewed(commits: &[ReviewedCommit]) -> Vec<&str> {
        commits.iter().map(|c| c.commit.sha.as_str()).collect()
    }

    fn overlay(reviews: &[CommitReview]) -> Reviewed {
        let commits = vec![
            commit("tagged", "todo #1", 150),
            commit("inside", "x", 160),
            commit("outside", "x", 900),
        ];
        let found = classify(1, 0, &[interval(100, Some(200))], 1_000, commits.clone());
        apply_reviews(found, &commits, reviews)
    }

    #[test]
    fn verdicts_move_possible_commits() {
        let yes = overlay(&[review("inside", true)]);
        assert_eq!(reviewed(&yes.reviewed), ["inside"]);
        assert!(yes.possible.is_empty());
        let no = overlay(&[review("inside", false)]);
        assert_eq!(reviewed(&no.rejected), ["inside"]);
        assert!(no.possible.is_empty() && no.reviewed.is_empty());
        let none = overlay(&[]);
        assert_eq!(reviewed(&none.possible), ["inside"]);
        assert!(none.possible[0].review.is_none());
    }

    #[test]
    fn a_tagged_commit_stays_confirmed_when_rejected() {
        let found = overlay(&[review("tagged", false)]);
        assert_eq!(reviewed(&found.confirmed), ["tagged"]);
        assert!(!found.confirmed[0].review.as_ref().unwrap().belongs);
        assert!(found.rejected.is_empty());
    }

    #[test]
    fn a_reviewer_can_add_a_commit_outside_both_lists() {
        let yes = overlay(&[review("outside", true)]);
        assert_eq!(reviewed(&yes.reviewed), ["outside"]);
        let no = overlay(&[review("outside", false)]);
        assert!(no.reviewed.is_empty() && no.rejected.is_empty());
    }

    /// rebase 后旧提交号不在窗口里。
    #[test]
    fn a_verdict_for_a_vanished_commit_is_ignored() {
        let found = overlay(&[review("gone", true)]);
        assert!(found.reviewed.is_empty() && found.rejected.is_empty());
        assert_eq!(reviewed(&found.possible), ["inside"]);
    }

    /// 恢复对话后会话 id 换了,对话 id 不变,仍是自评。
    #[test]
    fn self_review_matches_session_or_conversation_id() {
        let mut by_session = interval(0, None);
        by_session.session_id = Some("s".into());
        let mut by_conversation = interval(0, None);
        by_conversation.session_id = Some("old".into());
        by_conversation.conversation_id = Some("c".into());
        assert!(is_self_review(&review("a", true), &[by_session]));
        assert!(is_self_review(&review("a", true), &[by_conversation]));
        assert!(!is_self_review(&review("a", true), &[interval(0, None)]));
        let mut unknown = review("a", true);
        unknown.session_id = None;
        unknown.conversation_id = None;
        assert!(!is_self_review(&unknown, &[interval(0, None)]));
    }
}
