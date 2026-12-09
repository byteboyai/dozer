//! 状态机 / 收藏夹 / `update` 的单元测试(自 `dozer-app::extensions::browser` 原样搬来,断言不变)。

use crate::bookmarks::{
    OPTIMISTIC_BOOKMARK_ID, bookmark_status, optimistic_add, optimistic_remove,
};
use crate::testing::{FakeBookmark, TIMEOUT, runtime};
use crate::{Message, State, Tabs, WEB_OWNER, request_bookmarks_refresh, update};
use dozer_model::{BookmarkInfo, BookmarkScope};
use dozer_services::ServiceErrorKind;
use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

fn service_for_test() -> std::sync::Arc<dyn dozer_services::BookmarkService> {
    FakeBookmark::default().into_service()
}

fn bm(id: i64, scope: BookmarkScope, project_id: Option<i64>, url: &str) -> BookmarkInfo {
    BookmarkInfo {
        id,
        scope,
        project_id,
        url: url.into(),
        title: url.into(),
        created_ms: 0,
    }
}

#[test]
fn bookmark_status_detects_global_and_project_independently() {
    let list = vec![
        bm(1, BookmarkScope::Global, None, "https://a.com"),
        bm(2, BookmarkScope::Project, Some(7), "https://a.com"),
    ];
    let status = bookmark_status(&list, "https://a.com", Some(7));
    assert_eq!(status.global, Some(1));
    assert_eq!(status.project, Some(2));
    assert!(status.is_bookmarked());
}

#[test]
fn bookmark_status_project_none_when_no_project_open() {
    let list = vec![bm(1, BookmarkScope::Global, None, "https://a.com")];
    let status = bookmark_status(&list, "https://a.com", None);
    assert_eq!(status.global, Some(1));
    assert_eq!(status.project, None);
}

#[test]
fn bookmark_status_project_scoped_to_current_project_only() {
    let list = vec![bm(1, BookmarkScope::Project, Some(7), "https://a.com")];
    let status = bookmark_status(&list, "https://a.com", Some(8));
    assert_eq!(status.project, None, "不该看到别的项目的收藏");
}

#[test]
fn is_bookmarked_false_when_neither_side_has_it() {
    let list: Vec<BookmarkInfo> = vec![];
    assert!(!bookmark_status(&list, "https://a.com", Some(1)).is_bookmarked());
}

#[test]
fn optimistic_add_appends_new_entry() {
    let mut list = vec![];
    optimistic_add(
        &mut list,
        BookmarkScope::Global,
        None,
        "https://a.com",
        "A",
        100,
    );
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, OPTIMISTIC_BOOKMARK_ID);
    assert_eq!(list[0].title, "A");
}

#[test]
fn optimistic_add_is_idempotent_for_same_scope_and_url() {
    let mut list = vec![];
    optimistic_add(
        &mut list,
        BookmarkScope::Global,
        None,
        "https://a.com",
        "A",
        100,
    );
    optimistic_add(
        &mut list,
        BookmarkScope::Global,
        None,
        "https://a.com",
        "改名",
        200,
    );
    assert_eq!(list.len(), 1, "已存在则不重复插入");
    assert_eq!(list[0].title, "A");
}

#[test]
fn optimistic_add_allows_same_url_in_different_scope() {
    let mut list = vec![];
    optimistic_add(
        &mut list,
        BookmarkScope::Global,
        None,
        "https://a.com",
        "A",
        100,
    );
    optimistic_add(
        &mut list,
        BookmarkScope::Project,
        Some(1),
        "https://a.com",
        "A",
        100,
    );
    assert_eq!(list.len(), 2);
}

#[test]
fn optimistic_remove_filters_by_id() {
    let mut list = vec![
        bm(1, BookmarkScope::Global, None, "https://a.com"),
        bm(2, BookmarkScope::Global, None, "https://b.com"),
    ];
    optimistic_remove(&mut list, 1);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, 2);
}

#[test]
fn optimistic_remove_unknown_id_is_noop() {
    let mut list = vec![bm(1, BookmarkScope::Global, None, "https://a.com")];
    optimistic_remove(&mut list, 999);
    assert_eq!(list.len(), 1);
}

#[tokio::test]
async fn update_open_url_clears_error() {
    let mut state = State {
        error: Some(dozer_model::LocalizedText::literal(
            WEB_OWNER,
            "stale error",
        )),
        ..State::default()
    };
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    update(
        &mut state,
        Message::OpenUrl("http://a.com".into()),
        Some(1),
        &service,
        &handle,
        |_| {},
    );
    assert!(state.error.is_none());
    assert_eq!(state.tabs.tabs().len(), 2);
}

#[tokio::test]
async fn update_title_loaded_applies_html_title() {
    let mut state = State {
        autocomplete: Default::default(),
        requests: Default::default(),
        tabs: Tabs::default(),
        error: None,
        bookmarks: Vec::new(),
        bookmarks_open: false,
        hover: Default::default(),
        tooltip_starts: Default::default(),
        addr_select_all_pending: false,
        find: None,
        find_requests: Vec::new(),
        agent_states: Default::default(),
        scope_menu_open: false,
        clear_scope_confirming: false,
        clear_scope_request: false,
        migration_notice: false,
        migration_notice_dismissed: false,
    };
    let id = state.tabs.open_url("https://example.com".into());
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    update(
        &mut state,
        Message::TitleLoaded(id, "Example Home".into()),
        Some(1),
        &service,
        &handle,
        |_| {},
    );
    assert_eq!(state.tabs.tabs()[0].title, "Example Home");
    // 空标题不覆盖 URL 标题。
    update(
        &mut state,
        Message::TitleLoaded(id, "".into()),
        Some(1),
        &service,
        &handle,
        |_| {},
    );
    assert_eq!(state.tabs.tabs()[0].title, "Example Home");
}

#[tokio::test]
async fn update_addr_submit_opens_in_active_tab() {
    let mut state = State::default();
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    update(
        &mut state,
        Message::AddrInput("http://a.com".to_string()),
        Some(1),
        &service,
        &handle,
        |_| {},
    );
    update(
        &mut state,
        Message::AddrSubmit,
        Some(1),
        &service,
        &handle,
        |_| {},
    );
    assert_eq!(
        state.tabs.tabs().len(),
        1,
        "默认带一个 about:blank(下标 0),提交应在该激活 tab 打开而不新增"
    );
    assert_eq!(state.tabs.tabs()[0].url, "http://a.com");
}

#[tokio::test]
async fn addr_text_mirrors_the_address_buffer() {
    let mut state = State::default();
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    assert_eq!(state.addr_text(), "");
    update(
        &mut state,
        Message::AddrInput("abc".to_string()),
        Some(1),
        &service,
        &handle,
        |_| {},
    );
    assert_eq!(state.addr_text(), "abc");
    update(
        &mut state,
        Message::AddrSubmit,
        Some(1),
        &service,
        &handle,
        |_| {},
    );
    assert_eq!(state.addr_text(), "", "提交取走草稿");
}

#[tokio::test]
async fn update_addr_submit_local_path_opens_a_file_url_in_the_active_tab() {
    let mut state = State::default();
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    update(
        &mut state,
        Message::AddrInput("/tmp/x".to_string()),
        Some(1),
        &service,
        &handle,
        |_| {},
    );
    update(
        &mut state,
        Message::AddrSubmit,
        Some(1),
        &service,
        &handle,
        |_| {},
    );
    assert!(state.error.is_none());
    assert_eq!(state.tabs.tabs().len(), 1, "复用激活 tab,不新增");
    assert_eq!(state.tabs.tabs()[0].url, "file:///tmp/x");
}

#[tokio::test]
async fn update_star_click_toggles_bookmark() {
    let mut state = State {
        error: Some(dozer_model::LocalizedText::literal(
            WEB_OWNER,
            "stale error",
        )),
        ..State::default()
    };
    state.tabs.open_url("http://a.com".into());
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();

    // 未收藏 → 点击星标直接加入**本项目**收藏(并清掉旧错误)。
    let emitted = Arc::new(Mutex::new(Vec::new()));
    let sink = emitted.clone();
    update(
        &mut state,
        Message::StarClick,
        Some(1),
        &service,
        &handle,
        move |m| sink.lock().unwrap().push(m),
    );
    assert!(state.error.is_none());
    // 内核会把这些派发消息继续喂回 update(模拟 dispatch)。
    for m in emitted.lock().unwrap().drain(..) {
        update(&mut state, m, Some(1), &service, &handle, |_| {});
    }
    assert_eq!(state.bookmarks.len(), 1);
    assert_eq!(state.bookmarks[0].scope, BookmarkScope::Project);
    assert_eq!(state.bookmarks[0].project_id, Some(1));

    // 已收藏 → 再点星标取消收藏。
    let emitted = Arc::new(Mutex::new(Vec::new()));
    let sink = emitted.clone();
    update(
        &mut state,
        Message::StarClick,
        Some(1),
        &service,
        &handle,
        move |m| sink.lock().unwrap().push(m),
    );
    for m in emitted.lock().unwrap().drain(..) {
        update(&mut state, m, Some(1), &service, &handle, |_| {});
    }
    assert!(state.bookmarks.is_empty());
}

/// 首页的全局浏览器没有项目:星标仍然加入全局收藏。
#[tokio::test]
async fn update_star_click_without_a_project_bookmarks_globally() {
    let mut state = State::default();
    state.tabs.open_url("http://a.com".into());
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    let emitted = Arc::new(Mutex::new(Vec::new()));
    let sink = emitted.clone();
    update(
        &mut state,
        Message::StarClick,
        None,
        &service,
        &handle,
        move |m| sink.lock().unwrap().push(m),
    );
    for m in emitted.lock().unwrap().drain(..) {
        update(&mut state, m, None, &service, &handle, |_| {});
    }
    assert_eq!(state.bookmarks.len(), 1);
    assert_eq!(state.bookmarks[0].scope, BookmarkScope::Global);
    assert_eq!(state.bookmarks[0].project_id, None);
}

/// 一条只存在于全局的旧收藏也让星标显示为已收藏,再点移除它(不会再额外加一条项目收藏)。
#[tokio::test]
async fn update_star_click_removes_a_legacy_global_bookmark() {
    let mut state = State::default();
    state.tabs.open_url("http://a.com".into());
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    state.bookmarks = vec![dozer_model::BookmarkInfo {
        id: 7,
        scope: BookmarkScope::Global,
        project_id: None,
        url: "http://a.com".into(),
        title: "a".into(),
        created_ms: 0,
    }];
    let emitted = Arc::new(Mutex::new(Vec::new()));
    let sink = emitted.clone();
    update(
        &mut state,
        Message::StarClick,
        Some(1),
        &service,
        &handle,
        move |m| sink.lock().unwrap().push(m),
    );
    for m in emitted.lock().unwrap().drain(..) {
        update(&mut state, m, Some(1), &service, &handle, |_| {});
    }
    assert!(state.bookmarks.is_empty());
}

#[tokio::test]
async fn update_bookmarks_toggle_flips_panel() {
    let mut state = State::default();
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    update(
        &mut state,
        Message::BookmarksToggle,
        Some(1),
        &service,
        &handle,
        |_| {},
    );
    assert!(state.bookmarks_open);
}

#[tokio::test]
async fn update_bookmark_add_without_active_tab_is_noop() {
    // `State::default()` 现在自带一个 about:blank 标签页,不再是空标签;
    // 要测"无激活 tab 时收藏是 no-op"的守卫分支,显式构造一个空标签状态。
    let mut state = State {
        autocomplete: Default::default(),
        requests: Default::default(),
        tabs: Tabs::default(),
        error: None,
        bookmarks: Vec::new(),
        bookmarks_open: false,
        hover: HashMap::new(),
        tooltip_starts: HashMap::new(),
        addr_select_all_pending: false,
        find: None,
        find_requests: Vec::new(),
        agent_states: HashMap::new(),
        scope_menu_open: false,
        clear_scope_confirming: false,
        clear_scope_request: false,
        migration_notice: false,
        migration_notice_dismissed: false,
    };
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    update(
        &mut state,
        Message::BookmarkAdd(BookmarkScope::Global),
        Some(1),
        &service,
        &handle,
        |_| panic!("无 tab 时不该 emit"),
    );
    assert!(state.bookmarks.is_empty());
}

#[tokio::test]
async fn update_bookmark_add_global_optimistically_inserts() {
    let mut state = State::default();
    state.tabs.open_url("http://a.com".into());
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    update(
        &mut state,
        Message::BookmarkAdd(BookmarkScope::Global),
        Some(1),
        &service,
        &handle,
        |_| {},
    );
    assert_eq!(state.bookmarks.len(), 1);
    assert_eq!(state.bookmarks[0].scope, BookmarkScope::Global);
    assert_eq!(state.bookmarks[0].project_id, None);
}

#[tokio::test]
async fn update_bookmark_add_project_scope_without_project_id_is_local_only() {
    let mut state = State::default();
    state.tabs.open_url("http://a.com".into());
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    update(
        &mut state,
        Message::BookmarkAdd(BookmarkScope::Project),
        None,
        &service,
        &handle,
        |_| panic!("project_id 为 None 时不该 emit 网络请求"),
    );
    assert_eq!(state.bookmarks.len(), 1, "本地乐观更新仍然发生");
}

#[tokio::test]
async fn update_bookmark_remove_filters_local_cache() {
    let mut state = State {
        bookmarks: vec![bm(1, BookmarkScope::Global, None, "https://a.com")],
        ..State::default()
    };
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    update(
        &mut state,
        Message::BookmarkRemove(1),
        Some(1),
        &service,
        &handle,
        |_| {},
    );
    assert!(state.bookmarks.is_empty());
}

#[tokio::test]
async fn update_bookmarks_loaded_replaces_local_cache() {
    let mut state = State {
        bookmarks: vec![bm(1, BookmarkScope::Global, None, "https://stale.com")],
        ..State::default()
    };
    let fresh = vec![bm(2, BookmarkScope::Global, None, "https://fresh.com")];
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    update(
        &mut state,
        Message::BookmarksLoaded(Some(1), Ok(fresh.clone())),
        Some(1),
        &service,
        &handle,
        |_| {},
    );
    assert_eq!(state.bookmarks, fresh);
}

#[tokio::test]
async fn update_bookmarks_mutated_error_sets_state_error() {
    let mut state = State::default();
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    update(
        &mut state,
        Message::BookmarksMutated(Some(1), Err("boom".to_string())),
        Some(1),
        &service,
        &handle,
        |_| {},
    );
    assert_eq!(
        state.error,
        Some(crate::i18n::panel_keyed_args(
            WEB_OWNER,
            "error.bookmarks_op_failed",
            "Bookmark operation failed: {e}",
            &[("e", "boom")],
        ))
    );
}

#[test]
fn state_accessors_delegate_to_tabs() {
    let mut state = State::default();
    assert!(!state.addr_focused());
    // 默认带一个 about:blank 标签页,它就是激活 tab
    assert_eq!(state.active_webview_id(), Some(0));
    assert_eq!(state.desired_webviews().len(), 1);
    state.tabs.open_url("http://a.com".into());
    state.set_addr_focused(true);
    assert!(state.addr_focused());
    state.set_addr_focused(false);
    assert!(!state.addr_focused());
    // 新开的 a.com 成为激活 tab,空标签仍在列表里
    assert_eq!(state.active_webview_id(), Some(1));
    assert_eq!(state.desired_webviews().len(), 2);
}

fn collect() -> (impl Fn(Message) + Send + 'static, mpsc::Receiver<Message>) {
    let (tx, rx) = mpsc::channel();
    (
        move |m| {
            let _ = tx.send(m);
        },
        rx,
    )
}

fn fake_service(fake: &FakeBookmark) -> std::sync::Arc<dyn dozer_services::BookmarkService> {
    fake.clone().into_service()
}

#[test]
fn refresh_emits_the_list_or_the_service_error() {
    let rt = runtime();
    let fake = FakeBookmark::default().with_items(vec![bm(
        1,
        BookmarkScope::Global,
        None,
        "https://a.com",
    )]);
    let (emit, rx) = collect();
    request_bookmarks_refresh(
        &Default::default(),
        Some(1),
        &fake_service(&fake),
        rt.handle(),
        emit,
    );
    match rx.recv_timeout(TIMEOUT).unwrap().result_payload() {
        Message::BookmarksLoaded(Some(1), Ok(v)) => assert_eq!(v.len(), 1),
        other => panic!("unexpected: {other:?}"),
    }
    assert_eq!(fake.calls(), vec!["list_bookmarks(Some(1))".to_string()]);

    let fake =
        FakeBookmark::default().with_list_error(ServiceErrorKind::Rejected, "daemon 错误: boom");
    let (emit, rx) = collect();
    request_bookmarks_refresh(
        &Default::default(),
        None,
        &fake_service(&fake),
        rt.handle(),
        emit,
    );
    match rx.recv_timeout(TIMEOUT).unwrap().result_payload() {
        Message::BookmarksLoaded(None, Err(e)) => {
            assert_eq!(
                (e.kind, e.message.as_str()),
                (ServiceErrorKind::Rejected, "daemon 错误: boom")
            );
        }
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn a_failed_load_keeps_the_cache_and_unavailable_stays_silent() {
    let rt = runtime();
    let cached = vec![bm(1, BookmarkScope::Global, None, "https://a.com")];
    let mut state = State {
        bookmarks: cached.clone(),
        ..State::default()
    };
    let (emit, _rx) = collect();
    update(
        &mut state,
        Message::BookmarksLoaded(
            Some(1),
            Err(dozer_services::ServiceError::new(
                ServiceErrorKind::Unavailable,
                "daemon 断开",
            )),
        ),
        Some(1),
        &fake_service(&FakeBookmark::default()),
        rt.handle(),
        emit,
    );
    assert_eq!(state.bookmarks, cached, "读失败不得清空缓存");
    assert!(
        state.error.is_none(),
        "Unavailable 由顶栏徽标表达,不写内联错误"
    );
}

#[test]
fn a_rejected_load_keeps_the_cache_and_sets_the_inline_error() {
    let rt = runtime();
    let cached = vec![bm(1, BookmarkScope::Global, None, "https://a.com")];
    let mut state = State {
        bookmarks: cached.clone(),
        ..State::default()
    };
    let (emit, _rx) = collect();
    update(
        &mut state,
        Message::BookmarksLoaded(
            Some(1),
            Err(dozer_services::ServiceError::new(
                ServiceErrorKind::Rejected,
                "daemon 错误: boom",
            )),
        ),
        Some(1),
        &fake_service(&FakeBookmark::default()),
        rt.handle(),
        emit,
    );
    assert_eq!(state.bookmarks, cached);
    assert_eq!(
        state.error,
        Some(crate::i18n::panel_keyed_args(
            WEB_OWNER,
            "error.bookmarks_load_failed",
            "Failed to load bookmarks: {e}",
            &[("e", "daemon 错误: boom")],
        ))
    );
}

#[test]
fn add_passes_scope_target_project_url_and_title_to_the_service() {
    let rt = runtime();
    let fake = FakeBookmark::default();
    let mut state = State::default();
    let id = state.tabs.open_url("http://a.com".into());
    let _ = id;
    let (url, title) = {
        let t = &state.tabs.tabs()[state.tabs.active_idx()];
        (t.url.clone(), t.title.clone())
    };
    let (emit, rx) = collect();
    update(
        &mut state,
        Message::BookmarkAdd(BookmarkScope::Project),
        Some(7),
        &fake_service(&fake),
        rt.handle(),
        emit,
    );
    assert!(matches!(
        rx.recv_timeout(TIMEOUT).unwrap().result_payload(),
        Message::BookmarksMutated(Some(7), Ok(()))
    ));
    assert_eq!(
        fake.calls(),
        vec![format!("add_bookmark(Project,Some(7),{url},{title})")]
    );

    let fake = FakeBookmark::default();
    let (emit, rx) = collect();
    update(
        &mut state,
        Message::BookmarkAdd(BookmarkScope::Global),
        Some(7),
        &fake_service(&fake),
        rt.handle(),
        emit,
    );
    assert!(matches!(
        rx.recv_timeout(TIMEOUT).unwrap().result_payload(),
        Message::BookmarksMutated(Some(7), Ok(()))
    ));
    assert_eq!(
        fake.calls(),
        vec![format!("add_bookmark(Global,None,{url},{title})")],
        "Global 收藏的目标项目恒为 None"
    );
}

#[test]
fn add_failure_text_is_the_service_message_unchanged() {
    let rt = runtime();
    let fake =
        FakeBookmark::default().with_write_error(ServiceErrorKind::Rejected, "daemon 错误: boom");
    let mut state = State::default();
    state.tabs.open_url("http://a.com".into());
    let (emit, rx) = collect();
    update(
        &mut state,
        Message::BookmarkAdd(BookmarkScope::Global),
        Some(1),
        &fake_service(&fake),
        rt.handle(),
        emit,
    );
    match rx.recv_timeout(TIMEOUT).unwrap().result_payload() {
        Message::BookmarksMutated(Some(1), Err(text)) => assert_eq!(text, "daemon 错误: boom"),
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn remove_calls_the_service_and_mutated_triggers_one_list() {
    let rt = runtime();
    let fake = FakeBookmark::default();
    let mut state = State {
        bookmarks: vec![bm(3, BookmarkScope::Global, None, "https://a.com")],
        ..State::default()
    };
    let (emit, rx) = collect();
    update(
        &mut state,
        Message::BookmarkRemove(3),
        Some(1),
        &fake_service(&fake),
        rt.handle(),
        emit,
    );
    assert!(matches!(
        rx.recv_timeout(TIMEOUT).unwrap().result_payload(),
        Message::BookmarksMutated(Some(1), Ok(()))
    ));
    assert_eq!(fake.calls(), vec!["remove_bookmark(3)".to_string()]);

    let (emit, rx) = collect();
    update(
        &mut state,
        Message::BookmarksMutated(Some(1), Ok(())),
        Some(1),
        &fake_service(&fake),
        rt.handle(),
        emit,
    );
    assert!(matches!(
        rx.recv_timeout(TIMEOUT).unwrap().result_payload(),
        Message::BookmarksLoaded(Some(1), Ok(_))
    ));
    assert_eq!(
        fake.calls().last().map(String::as_str),
        Some("list_bookmarks(Some(1))")
    );
}

#[test]
fn stale_bookmark_reads_and_reopened_panel_mutations_are_ignored() {
    let rt = runtime();
    let service = fake_service(&FakeBookmark::default());
    let mut state = State::default();
    let old = state.requests.begin(Some(1), "bookmarks");
    let new = state.requests.begin(Some(1), "bookmarks");
    let apply = |state: &mut State, msg| update(state, msg, Some(1), &service, rt.handle(), |_| {});
    apply(
        &mut state,
        Message::AsyncResult(
            new.clone(),
            Box::new(Message::BookmarksLoaded(
                Some(1),
                Err(dozer_services::ServiceError::new(
                    ServiceErrorKind::Rejected,
                    "current",
                )),
            )),
        ),
    );
    apply(
        &mut state,
        Message::AsyncResult(
            old.clone(),
            Box::new(Message::BookmarksLoaded(
                Some(1),
                Err(dozer_services::ServiceError::new(
                    ServiceErrorKind::Rejected,
                    "old",
                )),
            )),
        ),
    );
    assert_eq!(
        state
            .error
            .as_ref()
            .unwrap()
            .args
            .get("e")
            .map(String::as_str),
        Some("current")
    );
    apply(
        &mut state,
        Message::AsyncResult(
            new,
            Box::new(Message::BookmarksLoaded(
                Some(1),
                Ok(vec![bm(2, BookmarkScope::Global, None, "https://new")]),
            )),
        ),
    );
    apply(
        &mut state,
        Message::AsyncResult(old, Box::new(Message::BookmarksLoaded(Some(1), Ok(vec![])))),
    );
    assert_eq!(state.bookmarks[0].id, 2);
    let mut home = State::default();
    let home_request = home.requests.begin(None, "bookmarks");
    update(
        &mut home,
        Message::AsyncResult(
            home_request,
            Box::new(Message::BookmarksLoaded(
                None,
                Ok(vec![bm(3, BookmarkScope::Global, None, "https://home")]),
            )),
        ),
        None,
        &service,
        rt.handle(),
        |_| {},
    );
    assert_eq!(home.bookmarks[0].id, 3);
    let mut reopened = State::default();
    apply(
        &mut reopened,
        Message::AsyncResult(
            state.requests.scope(Some(1)),
            Box::new(Message::BookmarksMutated(
                Some(1),
                Err("old mutation".into()),
            )),
        ),
    );
    assert!(reopened.error.is_none());
    let global = state.requests.begin(None, "bookmarks");
    assert_eq!(dozer_panel_host::project_of(global.scope()), None);
    apply(
        &mut reopened,
        Message::AsyncResult(global, Box::new(Message::BookmarksLoaded(None, Ok(vec![])))),
    );
    assert!(reopened.error.is_none());
}

#[tokio::test]
async fn async_result_with_foreign_scope_is_dropped() {
    let mut state = State::default();
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    let cached = vec![bm(1, BookmarkScope::Global, None, "https://keep")];
    state.bookmarks = cached.clone();
    // 令牌属于项目 2,而当前实例是项目 1:结果必须被丢弃。
    let foreign = state.requests.begin(Some(2), "bookmarks");
    update(
        &mut state,
        Message::AsyncResult(
            foreign,
            Box::new(Message::BookmarksLoaded(
                Some(2),
                Ok(vec![bm(9, BookmarkScope::Project, Some(2), "https://x")]),
            )),
        ),
        Some(1),
        &service,
        &handle,
        |_| {},
    );
    assert_eq!(state.bookmarks, cached);
}

#[test]
fn global_instance_never_shows_project_bookmark_status() {
    let list = vec![bm(5, BookmarkScope::Project, Some(3), "https://a.com")];
    let status = bookmark_status(&list, "https://a.com", None);
    assert_eq!(status.project, None);
    assert_eq!(status.global, None);
}

#[tokio::test]
async fn closing_middle_tab_clears_hover_and_tooltip_state() {
    let mut state = State::default();
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    state.tabs.open_url("http://b.com".into());
    state.tabs.open_url("http://c.com".into());
    assert_eq!(state.tab_count(), 3);
    update(
        &mut state,
        Message::Hover(1, false, true),
        None,
        &service,
        &handle,
        |_| {},
    );
    // 把悬停计时起点回拨到 3s 前,模拟"已悬停满 2s"。
    state.tooltip_starts.insert(
        1,
        std::time::Instant::now() - std::time::Duration::from_secs(3),
    );
    for _ in 0..8 {
        state.advance_hover_anims();
    }
    assert!(state.hover_progress(1, false) > 0.9);
    assert!(state.hover_tooltip_ready(1));

    update(
        &mut state,
        Message::CloseTab(1),
        None,
        &service,
        &handle,
        |_| {},
    );
    assert_eq!(state.tab_count(), 2);
    assert_eq!(
        state.hover_progress(1, false),
        0.0,
        "新的第 2 个页签不该继承被关页签的悬停进度"
    );
    assert!(
        !state.hover_tooltip_ready(1),
        "新的第 2 个页签不该继承被关页签的 tooltip 计时"
    );
}

#[test]
fn reorder_tab_moves_tooltip_timer_with_the_slot() {
    let mut state = State::default();
    state.tabs.open_url("http://b.com".into());
    state.tabs.open_url("http://c.com".into());
    let started = std::time::Instant::now() - std::time::Duration::from_secs(3);
    state.tooltip_starts.insert(0, started);
    state.reorder_tab(0, 2);
    assert!(!state.hover_tooltip_ready(0));
    assert!(state.hover_tooltip_ready(2), "计时跟着被拖动的页签走");
}

#[test]
fn addr_select_all_pending_is_one_shot() {
    let mut state = State::default();
    assert!(!state.take_addr_select_all_pending());
    state.set_addr_focused(true);
    assert!(state.take_addr_select_all_pending());
    assert!(!state.take_addr_select_all_pending());
    // 已持有焦点时重复置 true 不再触发全选位。
    state.set_addr_focused(true);
    assert!(!state.take_addr_select_all_pending());
}

/// 评审补测(用户 2026-10-28 同意补):地址栏提交含空白、超长的 URL 时的现状行为,取自抽库后的实现
/// (与搬迁前一致),钉成黄金:**只 trim 两端空白**,内部空白原样保留,不拒绝、不报错;带 `://` 的原样,
/// 否则补 `https://`。`file://` 带空格同样原样接受(用户 2026-10-28 裁决:`file://` 要支持,不拒绝)。
#[tokio::test]
async fn addr_submit_keeps_inner_whitespace_and_long_urls_verbatim() {
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    let submit = |input: String| {
        let mut state = State::default();
        update(
            &mut state,
            Message::AddrInput(input),
            Some(1),
            &service,
            &handle,
            |_| {},
        );
        update(
            &mut state,
            Message::AddrSubmit,
            Some(1),
            &service,
            &handle,
            |_| {},
        );
        state
    };
    for (input, expected) in [
        // 两端空白(含制表符、换行)被 trim。
        ("  https://a.com/x \t\n", "https://a.com/x"),
        // 内部空白原样保留,不拒绝。
        ("https://a.com/x y", "https://a.com/x y"),
        // 无 scheme 的含空白输入照样补 https://,空白留在里面。
        ("exa mple.com", "https://exa mple.com"),
        // file:// 带空格:原样接受(要支持本地文件)。
        (
            "file:///Users/me/My File.html",
            "file:///Users/me/My File.html",
        ),
        // 单冒号 scheme 原样保留。
        ("about:blank", "about:blank"),
    ] {
        let st = submit(input.to_string());
        assert_eq!(st.tabs.tabs().len(), 1, "{input:?}");
        assert_eq!(st.tabs.tabs()[0].url, expected, "{input:?}");
        assert!(st.error.is_none(), "{input:?}");
    }
    // 超长 URL:不 panic,原样接受(没有长度上限)。
    let long = format!("https://a.com/{}", "x".repeat(100_000));
    let st = submit(long.clone());
    assert_eq!(st.tabs.tabs()[0].url, long);
    assert!(st.error.is_none());
}

#[tokio::test]
async fn addr_submit_opens_local_paths_and_ignores_blank_input() {
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    let submit = |input: String| {
        let mut state = State::default();
        update(
            &mut state,
            Message::AddrInput(input),
            Some(1),
            &service,
            &handle,
            |_| {},
        );
        update(
            &mut state,
            Message::AddrSubmit,
            Some(1),
            &service,
            &handle,
            |_| {},
        );
        state
    };
    for blank in ["", "   "] {
        let st = submit(blank.to_string());
        assert_eq!(st.tabs.tabs().len(), 1, "{blank:?}");
        assert_eq!(st.tabs.tabs()[0].url, "about:blank", "{blank:?}");
        assert!(st.error.is_none(), "{blank:?}");
    }
    // `file://` 带 `://` 被原样接受并导航激活 tab,不报错;以 `/` 开头的裸路径转成
    // `file://`(用户裁决 2026-10-28,取代搬迁前"拒绝本地路径"的旧行为);无法转换的
    // (`//host/..` 协议相对形式)仍报 `error.local_path`。
    let st = submit("file:///etc/passwd".to_string());
    assert_eq!(st.tabs.tabs().len(), 1);
    assert_eq!(st.tabs.tabs()[0].url, "file:///etc/passwd");
    assert!(st.error.is_none());
    let st = submit("/Users/x/My File.html".to_string());
    assert_eq!(st.tabs.tabs().len(), 1);
    assert_eq!(st.tabs.tabs()[0].url, "file:///Users/x/My%20File.html");
    assert!(st.error.is_none());
    let st = submit("//evil.com/x".to_string());
    assert_eq!(st.tabs.tabs()[0].url, "about:blank");
    assert_eq!(
        st.error,
        Some(dozer_model::LocalizedText::keyed(
            WEB_OWNER,
            "error.local_path",
            "Opening local files is not supported in the browser"
        ))
    );
    let long = format!("https://example.com/{}", "a".repeat(10_000));
    let st = submit(long.clone());
    assert_eq!(st.tabs.tabs().len(), 1);
    assert_eq!(st.tabs.tabs()[0].url, long);
    assert!(st.error.is_none());
}

/// 查找消息经 `update` 走完整条路:打开 → 输入 → 下一个 / 上一个 → 结果 → 关闭;宿主只看 `take_find_requests`。
#[tokio::test]
async fn find_messages_drive_the_find_bar_and_its_host_requests() {
    use crate::FindRequest;
    let mut state = State::default();
    let handle = tokio::runtime::Handle::current();
    let service = service_for_test();
    let send = |state: &mut State, m: Message| {
        update(state, m, Some(1), &service, &handle, |_| {});
    };
    send(&mut state, Message::FindOpen);
    assert!(state.find_open());
    assert!(state.take_find_focus_pending());
    send(&mut state, Message::FindInput("rust".into()));
    send(&mut state, Message::FindNext);
    send(&mut state, Message::FindPrev);
    assert_eq!(
        state.take_find_requests(),
        vec![
            FindRequest::Search {
                query: "rust".into(),
                backwards: false
            },
            FindRequest::Search {
                query: "rust".into(),
                backwards: false
            },
            FindRequest::Search {
                query: "rust".into(),
                backwards: true
            },
        ]
    );
    send(&mut state, Message::FindResult("rust".into(), false));
    assert_eq!(state.find_matched(), Some(false));
    // 换页签:上一个页面的结果作废,查找词保留。
    send(&mut state, Message::OpenUrl("https://a.com/".into()));
    send(&mut state, Message::SelectTab(0));
    assert_eq!(state.find_matched(), None);
    assert_eq!(state.find_query(), "rust");
    send(&mut state, Message::FindClose);
    assert!(!state.find_open());
    assert_eq!(state.take_find_requests(), vec![FindRequest::Clear]);
}

#[test]
fn agent_state_follows_stable_tab_ids_and_is_pruned_on_close() {
    use crate::AgentState;
    let mut state = State::default();
    let first = state.tabs.tabs()[0].id;
    let second = state.open_browser_tab("https://example.com".into());
    state.set_agent_state(first, AgentState::UserTakingOver);
    state.set_agent_state(second, AgentState::AwaitingUser);
    assert_eq!(state.agent_state(first), AgentState::UserTakingOver);
    assert_eq!(state.agent_state(second), AgentState::AwaitingUser);

    state.close_tab(0);
    assert_eq!(state.agent_state(first), AgentState::Idle);
    assert_eq!(state.agent_state(second), AgentState::AwaitingUser);
}

// ---- Task 5: scope 徽标 / 迁移说明条 / 清理二次确认 ----

fn run_update(state: &mut State, msg: Message) {
    let rt = runtime();
    update(state, msg, None, &service_for_test(), rt.handle(), |_| {});
}

#[test]
fn migration_notice_shows_once_then_stays_dismissed() {
    let mut state = State::default();
    assert!(!state.migration_notice_visible(), "宿主没说要显示就不显示");
    // 宿主在启动时(检测到旧 WebKit 数据且未读过)置位。
    state.set_migration_notice(true);
    assert!(state.migration_notice_visible());
    assert!(
        state.scope_strips_extra_px(6.0) > 0.0,
        "说明条占一行,网页几何要让出"
    );
    run_update(&mut state, Message::DismissMigrationNotice);
    assert!(!state.migration_notice_visible());
    assert_eq!(state.scope_strips_extra_px(6.0), 0.0);
    // 宿主在同一次运行里重复置位(例如每次同步)也不能把已关闭的条再弹出来。
    state.set_migration_notice(true);
    assert!(
        !state.migration_notice_visible(),
        "已读后本次运行内不再出现"
    );
    // 宿主(已持久化已读)下次启动不会再置位。
    let fresh = State::default();
    assert!(!fresh.migration_notice_visible());
}

#[test]
fn clear_scope_requires_confirmation() {
    let mut state = State::default();
    // 没有先询问就直接确认:不产生清理请求。
    run_update(&mut state, Message::ClearScopeConfirm);
    assert!(!state.take_clear_scope_request());
    // 打开菜单、点「清除」只进入确认态,仍然不清理。
    run_update(&mut state, Message::ScopeMenuToggle);
    assert!(state.scope_menu_open());
    run_update(&mut state, Message::ClearScopeAsk);
    assert!(state.clear_scope_confirming());
    assert!(!state.take_clear_scope_request(), "询问不等于确认");
    // 取消回到菜单,不清理。
    run_update(&mut state, Message::ClearScopeCancel);
    assert!(!state.clear_scope_confirming());
    assert!(!state.take_clear_scope_request());
    // 再询问并确认:恰好一次请求,并关闭菜单。
    run_update(&mut state, Message::ClearScopeAsk);
    run_update(&mut state, Message::ClearScopeConfirm);
    assert!(state.take_clear_scope_request());
    assert!(!state.take_clear_scope_request(), "请求一次性消费");
    assert!(!state.scope_menu_open());
    assert!(!state.clear_scope_confirming());
}

#[test]
fn closing_the_scope_menu_drops_a_pending_confirmation() {
    let mut state = State::default();
    run_update(&mut state, Message::ScopeMenuToggle);
    run_update(&mut state, Message::ClearScopeAsk);
    run_update(&mut state, Message::ScopeMenuToggle);
    assert!(!state.scope_menu_open());
    run_update(&mut state, Message::ClearScopeConfirm);
    assert!(!state.take_clear_scope_request());
}
