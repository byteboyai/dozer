//! 同源 Todo 面板库(S3a):Dozer 与 Digger 共用的 Todo 面板数据层、视图层与 web 资源。
//!
//! 依赖闭包**不含** `dozer-app` / `dozer-client` / `dozer-core`。产品专属语义经注入提供,见 [`adapter`];
//! 请求追踪 / 激活上下文 / 提示发件箱来自共享的 `dozer-panel-host`。
//!
//! 任务列表的唯一权威源在 dozerd 侧 `dozer.db` 的 SQLite `todos` 表(TodoStore 归档)。本库只持有
//! 每个工作区上的渲染态(`WorkspaceState`)与视图 / 更新逻辑,List/Add/Toggle 经 `TodoService` 同步。

#[cfg(feature = "capabilities")]
pub mod capabilities;

#[cfg(feature = "ui")]
pub mod adapter;
#[cfg(feature = "ui")]
mod category_drag;
#[cfg(feature = "ui")]
pub mod detail_file;
#[cfg(feature = "ui")]
pub mod detail_links;
#[cfg(feature = "ui")]
pub mod detail_web;
#[cfg(feature = "ui")]
mod filter;

#[cfg(feature = "ui")]
pub mod i18n;
pub mod links;
#[cfg(feature = "ui")]
mod protocol;
#[cfg(feature = "ui")]
mod state;
#[cfg(feature = "ui")]
pub use state::DetailFileView;
#[cfg(feature = "ui")]
mod update;
#[cfg(feature = "ui")]
pub mod view;

/// 面板 owner id(spec §5):`locales/`(随库)。
pub const TODO_OWNER: &str = "dozer.todo";

/// Host 归属的文案 owner(宿主词表里的键,如 `webview.load_timeout`);值与 Dozer `i18n::HOST_OWNER` 相同。
pub const HOST_OWNER: &str = "dozer.host";

#[cfg(feature = "ui")]
pub use category_drag::*;
#[cfg(feature = "ui")]
pub use filter::*;
#[cfg(feature = "ui")]
pub use protocol::*;
#[cfg(feature = "ui")]
pub use state::*;
#[cfg(feature = "ui")]
pub use update::*;

/// 本 crate 自带的 todo-content web 资源根(`assets/todo-content/`,由 `web/todo-content/build.mjs` 构建)。
/// **唯一来源**:消费方(Dozer / Digger)从这条路径取 `host.html` / `todo-content.js` / `todo-content.css`,
/// 不各自留副本。返回 `PathBuf` 而非 `&'static Path`,便于消费方在打包态改为指向 `Contents/Resources/todo-content`。
#[cfg(feature = "ui")]
pub fn web_assets_root() -> std::path::PathBuf {
    std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/todo-content"))
}

#[cfg(test)]
#[cfg(feature = "ui")]
mod tests {
    use super::*;

    use dozer_model::{CategoryInfo, TodoInfo};

    fn todo_info(id: i64, text: &str, done: bool) -> TodoInfo {
        TodoInfo {
            id,
            project_id: 1,
            text: text.to_string(),
            done,
            paused: false,
            rank: 0,
            created_ms: 0,
            completed_at_ms: None,
            plan_date: None,
            dispatch_session_id: None,
            dispatch_at_ms: None,
            category_id: None,
            assigned_agent: None,
            created_by: None,
            updated_by: None,
            work_state: None,
            note: None,
        }
    }

    #[test]
    fn display_state_done_wins_over_dispatch() {
        let mut item = todo_info(1, "任务A", true);
        item.dispatch_session_id = Some("s1".into());
        assert_eq!(todo_display_state(&item, true), TodoState::Done);
        item.done = false;
        assert_eq!(todo_display_state(&item, true), TodoState::InProgress);
        assert_eq!(todo_display_state(&item, false), TodoState::Pending);
        item.dispatch_session_id = None;
        assert_eq!(todo_display_state(&item, true), TodoState::Pending);
    }

    #[test]
    fn completed_at_for_toggle_reflects_done() {
        let now = std::time::SystemTime::now();
        assert_eq!(completed_at_for_toggle(true, now), Some(now));
        assert_eq!(completed_at_for_toggle(false, now), None);
    }

    #[test]
    fn calendar_parse_plan_date_accepts_ymd_and_rejects_bad_input() {
        assert_eq!(parse_plan_date("2026-08-10"), Some((2026, 8, 10)));
        assert_eq!(parse_plan_date("2026-8-3"), Some((2026, 8, 3)));
        assert_eq!(parse_plan_date("2026-02-29"), None);
        assert_eq!(parse_plan_date("2024-02-29"), Some((2024, 2, 29)));
        assert_eq!(parse_plan_date("2026-13-01"), None);
        assert_eq!(parse_plan_date("08-10"), None);
        assert_eq!(parse_plan_date("2026-08"), None);
        assert_eq!(parse_plan_date("abc"), None);
    }

    #[test]
    fn display_plan_date_shows_month_day_only_for_the_current_year() {
        assert_eq!(display_plan_date(Some("2026-10-05"), 2026), "10-05");
        assert_eq!(display_plan_date(Some("2027-01-05"), 2026), "2027-01-05");
        assert_eq!(display_plan_date(Some("2025-12-31"), 2026), "2025-12-31");
        assert_eq!(display_plan_date(None, 2026), "-");
    }

    #[test]
    fn send_to_agent_text_names_the_task_id_as_context() {
        assert_eq!(
            i18n::agent_reference_text(118, "zh-CN"),
            "以dozer todo 任务#118为上下文(通过dozer mcp获取)。"
        );
        assert_eq!(
            i18n::agent_reference_text(118, "en"),
            "Use Dozer todo task #118 as context (fetch it via the dozer MCP)."
        );
    }

    #[test]
    fn datetime_is_minute_precision_in_the_local_zone() {
        let s = format_todo_datetime(1_766_275_200_000);
        // 形如 "2025-12-21 08:00";时区不同小时不同,只核对形状与日期范围。
        assert_eq!(s.len(), 16, "{s}");
        assert_eq!(&s[10..11], " ");
        assert_eq!(&s[13..14], ":");
        assert!(s.starts_with("2025-12-2"), "{s}");
    }

    #[test]
    fn calendar_math_matches_known_dates() {
        // 2026-12-01 是周二;2024 年 2 月有 29 天;2026-01-01 是周四。
        assert_eq!(first_weekday_of(2026, 12), 2);
        assert_eq!(first_weekday_of(2026, 1), 4);
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_in_month(2026, 12), 31);
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        let (y, m, d) = civil_from_days(days_from_civil(2026, 12, 21));
        assert_eq!((y, m, d), (2026, 12, 21));
    }

    fn local_day(ms: u64) -> (i64, u32, u32) {
        let secs = dozer_panel_host::local_time::to_local_secs((ms / 1000) as i64);
        civil_from_days(secs.div_euclid(86_400))
    }

    #[test]
    fn format_date_from_ms_includes_the_year() {
        // 按本机时区换算,期望值由时区偏移算出。
        let ms = 1_766_318_400_000;
        let (y, m, d) = local_day(ms);
        assert_eq!(format_todo_date(ms), format!("{y:04}-{m:02}-{d:02}"));
    }

    #[test]
    fn format_month_day_from_ms() {
        let ms = 1_766_318_400_000;
        let (_, m, d) = local_day(ms);
        assert_eq!(format_todo_month_day(ms), format!("{m:02}-{d:02}"));
    }

    #[test]
    fn task_title_for_session_finds_dispatched_task() {
        let mut ws_state = WorkspaceState {
            items: vec![todo_info(1, "任务A", false), todo_info(2, "任务B", false)],
            ..Default::default()
        };
        ws_state.items[1].dispatch_session_id = Some("sess-1".to_string());
        assert_eq!(ws_state.task_title_for_session("sess-1"), Some("任务B"));
    }

    #[test]
    fn task_title_for_session_none_when_no_dispatch_matches() {
        let ws_state = WorkspaceState {
            items: vec![todo_info(1, "任务A", false)],
            ..Default::default()
        };
        assert_eq!(ws_state.task_title_for_session("sess-1"), None);
    }

    fn cat(id: i64, parent_id: Option<i64>, name: &str) -> CategoryInfo {
        CategoryInfo {
            id,
            project_id: 1,
            parent_id,
            name: name.into(),
            rank: 0,
            created_ms: 0,
            auto_poll_enabled: false,
        }
    }

    #[test]
    fn visible_category_rows_flattens_by_expanded_state() {
        // 前端(展开) -> UI, 性能(未展开无子节点)
        //   UI(未展开) -> 组件库(不可见,父未展开)
        // 后端(未展开) -> 数据库(不可见)
        let categories = vec![
            cat(1, None, "前端"),
            cat(2, Some(1), "UI"),
            cat(3, Some(1), "性能"),
            cat(4, Some(2), "组件库"),
            cat(5, None, "后端"),
            cat(6, Some(5), "数据库"),
        ];
        let mut expanded = std::collections::HashSet::new();
        expanded.insert(1);
        let rows = visible_category_rows(&categories, &expanded);
        let visible_ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
        assert_eq!(
            visible_ids,
            vec![1, 2, 3, 5],
            "只展开了前端,UI/后端的子节点都不可见"
        );
        let front = rows.iter().find(|r| r.id == 1).unwrap();
        assert_eq!(front.depth, 0);
        assert!(front.has_children);
        assert!(front.expanded);
        let ui = rows.iter().find(|r| r.id == 2).unwrap();
        assert_eq!(ui.depth, 1);
        assert!(
            ui.has_children,
            "UI 有子节点组件库,即使未展开也要标记有子节点"
        );
        assert!(!ui.expanded);
        let perf = rows.iter().find(|r| r.id == 3).unwrap();
        assert!(!perf.has_children);
    }

    #[test]
    fn category_descendants_covers_multi_level_and_excludes_root() {
        let categories = vec![
            cat(1, None, "前端"),
            cat(2, Some(1), "UI"),
            cat(3, Some(2), "组件库"),
            cat(4, None, "后端"),
        ];
        let descendants = category_descendants(&categories, 1);
        assert_eq!(
            descendants,
            std::collections::HashSet::from([2, 3]),
            "根节点自己不算子孙,后端这条不相关分支不应该出现"
        );
        assert!(
            category_descendants(&categories, 3).is_empty(),
            "叶子节点没有子孙"
        );
    }

    #[test]
    fn filter_todos_by_category_all_returns_everything() {
        let todos = vec![todo_with_category(1, Some(10)), todo_with_category(2, None)];
        let categories = vec![cat(10, None, "分类")];
        let ids = filter_todos_by_category(&todos, &categories, &std::collections::BTreeSet::new());
        assert_eq!(ids, std::collections::HashSet::from([1, 2]));
    }

    #[test]
    fn filter_todos_by_category_uncategorized_only() {
        let todos = vec![todo_with_category(1, Some(10)), todo_with_category(2, None)];
        let selected = std::collections::BTreeSet::from([CategoryFilter::Uncategorized]);
        let ids = filter_todos_by_category(&todos, &[], &selected);
        assert_eq!(ids, std::collections::HashSet::from([2]));
    }

    #[test]
    fn filter_todos_by_category_node_includes_descendant_tasks() {
        // 前端(id 10) -> UI(id 11);任务 1 挂前端,任务 2 挂 UI,任务 3 未分类。
        // 选中"前端"应该看到任务 1 和任务 2(子孙汇总)。
        let todos = vec![
            todo_with_category(1, Some(10)),
            todo_with_category(2, Some(11)),
            todo_with_category(3, None),
        ];
        let categories = vec![cat(10, None, "前端"), cat(11, Some(10), "UI")];
        let ids = filter_todos_by_category(
            &todos,
            &categories,
            &std::collections::BTreeSet::from([CategoryFilter::Node(10)]),
        );
        assert_eq!(ids, std::collections::HashSet::from([1, 2]));
        // 选中叶子节点"UI"只看到任务 2。
        let ids = filter_todos_by_category(
            &todos,
            &categories,
            &std::collections::BTreeSet::from([CategoryFilter::Node(11)]),
        );
        assert_eq!(ids, std::collections::HashSet::from([2]));
    }

    #[test]
    fn filter_todos_by_category_multi_select_is_a_union() {
        let todos = vec![
            todo_with_category(1, Some(10)),
            todo_with_category(2, Some(20)),
            todo_with_category(3, None),
        ];
        let categories = vec![cat(10, None, "前端"), cat(20, None, "后端")];
        let selected = std::collections::BTreeSet::from([
            CategoryFilter::Node(10),
            CategoryFilter::Uncategorized,
        ]);
        let ids = filter_todos_by_category(&todos, &categories, &selected);
        assert_eq!(ids, std::collections::HashSet::from([1, 3]));
    }

    fn todo_by(id: i64, created_by: Option<&str>) -> TodoInfo {
        TodoInfo {
            created_by: created_by.map(str::to_string),
            ..todo_with_category(id, None)
        }
    }

    #[test]
    fn source_rows_list_user_first_then_agents_sorted_then_external_then_unknown() {
        let todos = vec![
            todo_by(1, Some("opencode")),
            todo_by(2, Some("claude")),
            todo_by(3, Some("claude")),
            todo_by(4, Some("external")),
            todo_by(5, None),
        ];
        assert_eq!(
            source_rows(&todos),
            vec![
                (SourceFilter::Creator("user".into()), 0),
                (SourceFilter::Creator("claude".into()), 2),
                (SourceFilter::Creator("opencode".into()), 1),
                (SourceFilter::Creator("external".into()), 1),
                (SourceFilter::Unknown, 1),
            ]
        );
        assert_eq!(
            source_rows(&[]),
            vec![(SourceFilter::Creator("user".into()), 0)],
            "没有任务时仍保留「我」这一行,external/unknown 不出现"
        );
    }

    #[test]
    fn filter_todos_by_source_matches_creator_and_unknown() {
        let todos = vec![
            todo_by(1, Some("user")),
            todo_by(2, Some("claude")),
            todo_by(3, None),
        ];
        let ids = |f: std::collections::BTreeSet<SourceFilter>| filter_todos_by_source(&todos, &f);
        assert_eq!(
            ids(std::collections::BTreeSet::new()),
            std::collections::HashSet::from([1, 2, 3])
        );
        assert_eq!(
            ids(std::collections::BTreeSet::from([SourceFilter::Creator(
                "claude".into()
            )])),
            std::collections::HashSet::from([2])
        );
        assert_eq!(
            ids(std::collections::BTreeSet::from([SourceFilter::Unknown])),
            std::collections::HashSet::from([3])
        );
        assert_eq!(
            ids(std::collections::BTreeSet::from([
                SourceFilter::Creator("user".into()),
                SourceFilter::Unknown,
            ])),
            std::collections::HashSet::from([1, 3]),
            "多选取并集"
        );
    }

    #[test]
    fn filter_todos_by_status_matches_any_selected_or_all() {
        let todos = vec![
            todo_with_category(1, None),
            todo_with_category(2, None),
            todo_with_category(3, None),
        ];
        let states = [
            TodoState::Pending,
            TodoState::InProgress,
            TodoState::Blocked,
        ];
        assert_eq!(
            filter_todos_by_status(&todos, &states, &std::collections::BTreeSet::new()),
            std::collections::HashSet::from([1, 2, 3])
        );
        let selected = std::collections::BTreeSet::from([TodoState::Pending]);
        assert_eq!(
            filter_todos_by_status(&todos, &states, &selected),
            std::collections::HashSet::from([1])
        );
        // 没有「受阻」选项:选「进行中」时同时包含受阻任务。
        let selected = std::collections::BTreeSet::from([TodoState::InProgress]);
        assert_eq!(
            filter_todos_by_status(&todos, &states, &selected),
            std::collections::HashSet::from([2, 3])
        );
        // 旧的「受阻」选中项按「进行中」生效。
        let selected = std::collections::BTreeSet::from([TodoState::Blocked]);
        assert_eq!(
            filter_todos_by_status(&todos, &states, &selected),
            std::collections::HashSet::from([2, 3])
        );
    }

    #[test]
    fn filter_toggles_add_and_remove_each_option_independently() {
        let mut ws = WorkspaceState::default();
        ws.toggle_category_filter(CategoryFilter::Node(1));
        ws.toggle_category_filter(CategoryFilter::Node(2));
        assert!(ws.category_selected().contains(&CategoryFilter::Node(1)));
        assert!(ws.category_selected().contains(&CategoryFilter::Node(2)));
        ws.toggle_category_filter(CategoryFilter::Node(1));
        assert!(!ws.category_selected().contains(&CategoryFilter::Node(1)));
        assert_eq!(ws.category_selected().len(), 1);

        ws.toggle_source_filter(SourceFilter::Creator("user".into()));
        ws.toggle_source_filter(SourceFilter::Unknown);
        ws.toggle_source_filter(SourceFilter::Unknown);
        assert_eq!(ws.source_selected().len(), 1);

        ws.toggle_status_filter(TodoState::Pending);
        ws.toggle_status_filter(TodoState::Blocked);
        assert_eq!(ws.status_selected().len(), 2);
        assert!(ws.status_selected().contains(&TodoState::InProgress));
        assert!(!ws.status_selected().contains(&TodoState::Blocked));
        ws.toggle_status_filter(TodoState::Pending);
        assert!(!ws.status_selected().contains(&TodoState::Pending));
    }

    fn todo_with_category(id: i64, category_id: Option<i64>) -> TodoInfo {
        TodoInfo {
            id,
            project_id: 1,
            text: format!("任务{id}"),
            done: false,
            paused: false,
            rank: 0,
            created_ms: 0,
            completed_at_ms: None,
            plan_date: None,
            dispatch_session_id: None,
            dispatch_at_ms: None,
            category_id,
            assigned_agent: None,
            created_by: None,
            updated_by: None,
            work_state: None,
            note: None,
        }
    }

    #[test]
    fn filters_whose_row_disappeared_are_dropped() {
        let mut mine = todo_info(1, "我的", false);
        mine.created_by = Some("user".into());
        let mut ws = WorkspaceState {
            items: vec![mine],
            ..WorkspaceState::default()
        };
        ws.toggle_category_filter(CategoryFilter::Node(7));
        ws.toggle_category_filter(CategoryFilter::Uncategorized);
        ws.toggle_source_filter(SourceFilter::Creator("claude".into()));
        ws.toggle_source_filter(SourceFilter::Creator("user".into()));
        ws.prune_category_filters();
        ws.prune_source_filters();
        assert_eq!(
            ws.category_selected().iter().collect::<Vec<_>>(),
            [&CategoryFilter::Uncategorized]
        );
        assert_eq!(
            ws.source_selected().iter().collect::<Vec<_>>(),
            [&SourceFilter::Creator("user".into())]
        );
    }

    #[test]
    fn start_flash_bumps_scroll_nonce_and_sets_selected_id() {
        let mut ws_state = WorkspaceState {
            items: vec![todo_info(5, "新", false), todo_info(6, "旧", false)],
            ..WorkspaceState::default()
        };
        assert_eq!(ws_state.scroll_nonce, 0);
        assert_eq!(ws_state.selected_id(), None);
        ws_state.start_flash(0);
        assert_eq!(ws_state.scroll_nonce, 1);
        assert_eq!(ws_state.selected_id(), Some(5));
        ws_state.start_flash(1);
        assert_eq!(ws_state.scroll_nonce, 2);
        assert_eq!(ws_state.selected_id(), Some(6));
    }

    // 审阅 Important 4:一次往返内连续新增两条,临时项的 id 不能撞(前端按 id 做 key 与路由)。
    #[test]
    fn optimistic_ids_are_unique_and_never_look_like_real_ids() {
        let mut ws_state = WorkspaceState::default();
        let a = ws_state.alloc_optimistic_id();
        let b = ws_state.alloc_optimistic_id();
        assert!(a != b);
        assert!(is_optimistic_id(a) && is_optimistic_id(b));
        assert!(!is_optimistic_id(1), "dozerd 的真实 id 从 1 起");
    }

    #[test]
    fn two_quick_optimistic_adds_get_distinct_ids_and_newest_is_on_top() {
        let mut ws_state = WorkspaceState {
            items: vec![todo_info(10, "已有", false)],
            ..WorkspaceState::default()
        };
        let first = insert_optimistic_todo(
            &mut ws_state,
            1,
            &NewTask {
                text: "第一条".into(),
                ..Default::default()
            },
        );
        let second = insert_optimistic_todo(
            &mut ws_state,
            1,
            &NewTask {
                text: "第二条".into(),
                ..Default::default()
            },
        );
        assert!(first != second);
        let ids: Vec<i64> = ws_state.items.iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![second, first, 10]);
        assert_eq!(ws_state.selected_id(), Some(second), "闪光落在最新一条上");
    }

    #[test]
    fn category_drag_lifecycle_arm_confirm_over_take() {
        let mut ws_state = WorkspaceState::default();
        assert!(ws_state.category_drag().is_none());
        ws_state.arm_category_drag(7, (10.0, 10.0), std::time::Instant::now());
        assert!(!ws_state.category_drag_confirmed());
        // Pending 期间设置悬停目标无效(不允许有任何反应)
        ws_state.set_category_drag_over(Some(DropTarget::Root));
        assert_eq!(ws_state.category_drag().unwrap().over, None);
        ws_state.confirm_category_drag();
        assert!(ws_state.category_drag_confirmed());
        ws_state.set_category_drag_over(Some(DropTarget::Node(3)));
        assert_eq!(
            ws_state.category_drag().unwrap().over,
            None,
            "不存在的目标 id 应被拒绝"
        );
        let taken = ws_state.take_category_drag().unwrap();
        assert_eq!(taken.source, 7);
        assert!(ws_state.category_drag().is_none());
    }

    // 审阅 Important 8:拖进一个折叠的分类后,新父节点要展开,否则被移动的节点(可能正是
    // 选中项)会从树里消失。
    #[test]
    fn reparent_expands_the_new_parent_so_the_node_stays_visible() {
        let mut ws_state = WorkspaceState::default();
        assert!(!ws_state.category_expanded().contains(&5));
        ws_state.expand_for_reparent(Some(5));
        assert!(ws_state.category_expanded().contains(&5));
        // 已展开的不会被收起(不是 toggle)
        ws_state.expand_for_reparent(Some(5));
        assert!(ws_state.category_expanded().contains(&5));
    }

    #[test]
    fn reparent_to_top_level_changes_no_expansion() {
        let mut ws_state = WorkspaceState::default();
        ws_state.expand_for_reparent(None);
        assert!(ws_state.category_expanded().is_empty());
    }

    #[test]
    fn cancel_category_drag_clears_any_phase() {
        let mut ws_state = WorkspaceState::default();
        ws_state.arm_category_drag(7, (0.0, 0.0), std::time::Instant::now());
        ws_state.cancel_category_drag();
        assert!(ws_state.category_drag().is_none());
        ws_state.cancel_category_drag(); // 幂等
    }
}
