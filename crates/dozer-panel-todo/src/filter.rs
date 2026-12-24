//! Todo 纯过滤/分类函数:关键字过滤、分类树行、后代分类、按分类过滤、
//! 完成时间戳。

use dozer_model::{CategoryInfo, TodoInfo};

use super::*;

/// 按 `parent_id` 把 `categories` 拼成树,按 `expanded` 展开态深度优先
/// 拍平成可见行(未展开节点的子孙不出现在结果里,但节点自身若有子节点
/// 仍会标 `has_children = true`,供左侧渲染箭头)。同级顺序按
/// `CategoryInfo.rank` 升序。
pub fn visible_category_rows(
    categories: &[CategoryInfo],
    expanded: &std::collections::HashSet<i64>,
) -> Vec<CategoryTreeRow> {
    let mut children_of: std::collections::HashMap<Option<i64>, Vec<&CategoryInfo>> =
        std::collections::HashMap::new();
    for c in categories {
        children_of.entry(c.parent_id).or_default().push(c);
    }
    for siblings in children_of.values_mut() {
        siblings.sort_by_key(|c| c.rank);
    }
    let mut rows = Vec::new();
    fn walk(
        parent: Option<i64>,
        depth: usize,
        children_of: &std::collections::HashMap<Option<i64>, Vec<&CategoryInfo>>,
        expanded: &std::collections::HashSet<i64>,
        rows: &mut Vec<CategoryTreeRow>,
    ) {
        let Some(siblings) = children_of.get(&parent) else {
            return;
        };
        for c in siblings {
            let has_children = children_of
                .get(&Some(c.id))
                .map(|v| !v.is_empty())
                .unwrap_or(false);
            let is_expanded = expanded.contains(&c.id);
            rows.push(CategoryTreeRow {
                id: c.id,
                name: c.name.clone(),
                depth,
                has_children,
                expanded: is_expanded,
            });
            if is_expanded {
                walk(Some(c.id), depth + 1, children_of, expanded, rows);
            }
        }
    }
    walk(None, 0, &children_of, expanded, &mut rows);
    rows
}

/// `root` 的全部子孙节点 id(不含 `root` 自己)。给"选中父节点汇总子孙
/// 任务"和"reparent 目标合法性校验"(GUI 侧提前拦截,dozerd 侧
/// `CategoryStore::reparent` 仍会再校验一次,双保险)复用。
pub fn category_descendants(
    categories: &[CategoryInfo],
    root: i64,
) -> std::collections::HashSet<i64> {
    let mut children_of: std::collections::HashMap<i64, Vec<i64>> =
        std::collections::HashMap::new();
    for c in categories {
        if let Some(p) = c.parent_id {
            children_of.entry(p).or_default().push(c.id);
        }
    }
    let mut out = std::collections::HashSet::new();
    let mut frontier = vec![root];
    while let Some(node) = frontier.pop() {
        if let Some(children) = children_of.get(&node) {
            for &child in children {
                if out.insert(child) {
                    frontier.push(child);
                }
            }
        }
    }
    out
}

/// 按当前分类多选集合,返回符合条件的任务 id 集合(不是下标——调用方
/// 若需要按下标跟既有 `filter_todos` 的结果取交集,自己按 `todos[i].id`
/// 是否在这个集合里判断)。空集表示不过滤(全部);同组多选取并集;
/// `Node(id)` 汇总该节点及其全部子孙下的任务。
pub fn filter_todos_by_category(
    todos: &[TodoInfo],
    categories: &[CategoryInfo],
    selected: &std::collections::BTreeSet<CategoryFilter>,
) -> std::collections::HashSet<i64> {
    if selected.is_empty() {
        return todos.iter().map(|t| t.id).collect();
    }
    let mut out = std::collections::HashSet::new();
    for filter in selected {
        match filter {
            CategoryFilter::Uncategorized => {
                out.extend(
                    todos
                        .iter()
                        .filter(|t| t.category_id.is_none())
                        .map(|t| t.id),
                );
            }
            CategoryFilter::Node(root) => {
                let mut allowed = category_descendants(categories, *root);
                allowed.insert(*root);
                out.extend(
                    todos
                        .iter()
                        .filter(|t| t.category_id.is_some_and(|cid| allowed.contains(&cid)))
                        .map(|t| t.id),
                );
            }
        }
    }
    out
}

/// 当前列表里出现过的来源及各自的任务数,供左侧「来源」区渲染。顺序固定:
/// 「我」永远在最前(即使一条都没有),其后 agent 按名字排序,「外部」其次,
/// 「未知」(创建者未声明)最后,只在确有这类任务时出现。
pub fn source_rows(todos: &[TodoInfo]) -> Vec<(SourceFilter, usize)> {
    let mut agents: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    let (mut user, mut external, mut unknown) = (0, 0, 0);
    for t in todos {
        match t.created_by.as_deref() {
            Some("user") => user += 1,
            Some("external") => external += 1,
            Some(agent) => *agents.entry(agent).or_default() += 1,
            None => unknown += 1,
        }
    }
    let mut rows = vec![(SourceFilter::Creator("user".into()), user)];
    rows.extend(
        agents
            .into_iter()
            .map(|(name, n)| (SourceFilter::Creator(name.to_string()), n)),
    );
    if external > 0 {
        rows.push((SourceFilter::Creator("external".into()), external));
    }
    if unknown > 0 {
        rows.push((SourceFilter::Unknown, unknown));
    }
    rows
}

/// 按来源多选集合筛选,返回符合条件的任务 id 集合(与 `filter_todos_by_category`
/// 同形,调用方取交集)。空集表示不过滤(全部来源);同组多选取并集。
pub fn filter_todos_by_source(
    todos: &[TodoInfo],
    selected: &std::collections::BTreeSet<SourceFilter>,
) -> std::collections::HashSet<i64> {
    if selected.is_empty() {
        return todos.iter().map(|t| t.id).collect();
    }
    todos
        .iter()
        .filter(|t| {
            selected.iter().any(|filter| match filter {
                SourceFilter::Creator(who) => t.created_by.as_deref() == Some(who.as_str()),
                SourceFilter::Unknown => t.created_by.is_none(),
            })
        })
        .map(|t| t.id)
        .collect()
}

/// 按状态多选集合筛选,返回符合条件的任务 id 集合(与 `states` 等长、按下标
/// 对齐 `todos`)。空集表示不过滤(全部状态);同组多选取并集。
/// 状态选择里「受阻」按「进行中」归并(见 `status_choice_state`):筛选
/// 「进行中」时同时包含受阻任务,旧的「受阻」选中项也按「进行中」生效。
pub fn filter_todos_by_status(
    todos: &[TodoInfo],
    states: &[TodoState],
    selected: &std::collections::BTreeSet<TodoState>,
) -> std::collections::HashSet<i64> {
    let selected: std::collections::BTreeSet<TodoState> = selected
        .iter()
        .map(|s| crate::status_choice_state(*s))
        .collect();
    todos
        .iter()
        .enumerate()
        .filter(|(i, _)| {
            selected.is_empty()
                || states
                    .get(*i)
                    .is_some_and(|s| selected.contains(&crate::status_choice_state(*s)))
        })
        .map(|(_, t)| t.id)
        .collect()
}

/// `done` 翻转成 `completed_at` 该有的值：完成 → `Some(now)`，取消
/// 完成 → `None`。抽成纯函数是为了能不起 GUI/不碰文件单测这条转换
/// 规则本身。
pub fn completed_at_for_toggle(
    done: bool,
    now: std::time::SystemTime,
) -> Option<std::time::SystemTime> {
    done.then_some(now)
}
