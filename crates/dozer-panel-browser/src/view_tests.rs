//! 视图构建测试:用一个测试用 `FakeDisplay` 实现 `BrowserDisplay`,断言各布局组合都能构建,
//! 且收藏夹侧栏收起时根本不向宿主要分隔条。

use crate::adapter::{BrowserAvailability, BrowserDisplay, BrowserRegion, chrome_top_px};
use crate::view::view;
use crate::{AgentState, State, Tabs};
use dozer_model::{BookmarkInfo, BookmarkScope};
use iced_widget::core::{Border, Element, Length, Padding};
use iced_widget::{Theme, button, text};
use std::cell::Cell;

type Renderer = iced_renderer::Renderer;

#[derive(Default)]
struct FakeDisplay {
    availability: BrowserAvailability,
    tab_divider_calls: Cell<usize>,
    bookmarks_divider_calls: Cell<usize>,
}

impl BrowserDisplay for FakeDisplay {
    fn region(&self) -> BrowserRegion {
        BrowserRegion {
            background: None,
            padding: Padding::new(4.0),
            gap: 2.0,
        }
    }

    fn locale(&self) -> &str {
        "en"
    }

    fn line_height_factor(&self) -> f32 {
        1.2
    }

    fn availability(&self) -> BrowserAvailability {
        self.availability.clone()
    }

    fn tab_divider<'a, M: 'a>(&self) -> Element<'a, M, Theme, Renderer> {
        self.tab_divider_calls.set(self.tab_divider_calls.get() + 1);
        iced_widget::Space::new().into()
    }

    fn bookmarks_divider<'a, M: Clone + 'a>(&self, on_drag: M) -> Element<'a, M, Theme, Renderer> {
        self.bookmarks_divider_calls
            .set(self.bookmarks_divider_calls.get() + 1);
        button(text("|")).on_press(on_drag).into()
    }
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

fn state_with(bookmarks_open: bool) -> State {
    let mut s = State::with_initial_url("https://a.com");
    s.tabs.open_url("https://b.com".into());
    s.bookmarks = vec![
        bm(1, BookmarkScope::Global, None, "https://a.com"),
        bm(2, BookmarkScope::Project, Some(7), "https://b.com"),
    ];
    s.error = Some(dozer_model::LocalizedText::keyed(
        crate::WEB_OWNER,
        "error.local_path",
        "Opening local files is not supported in the browser",
    ));
    s.bookmarks_open = bookmarks_open;
    s
}

/// 评审关注点 3:页签栏+地址栏让给 webview 的高度只有一个源头 `browser_chrome_top_px()`。
///
/// **局限(2026-10-28 复验):** 这条只证明 `chrome_top_px()` 转发给 byteui,是同义反复;视图实际排出的高度
/// 是否等于它量不出来——库里 `iced_renderer::Renderer` 随特性统一在 `()` 与真渲染器之间变,无头布局测量不稳;
/// 页签与分割线又是宿主注入的,fake 的高度会把待测的东西写进假设。几何侧的另一半在 `dozer-app` 的
/// `browser_geometry_takes_its_inset_only_from_browser_chrome_top_px`;视图侧靠人工验收。
#[test]
fn chrome_height_has_one_source() {
    assert_eq!(
        chrome_top_px(),
        byteui::theme::geometry::browser_chrome_top_px()
    );
}

#[test]
fn view_builds_for_every_bookmarks_and_mirror_combination() {
    for bookmarks_open in [false, true] {
        for mirror in [false, true] {
            for project_id in [None, Some(7)] {
                let display = FakeDisplay::default();
                let state = state_with(bookmarks_open);
                let _el: Element<'_, crate::Message, Theme, Renderer> = view(
                    &display,
                    &state,
                    project_id,
                    0.7,
                    Length::Fill,
                    Border::default(),
                    mirror,
                );
                assert_eq!(display.tab_divider_calls.get(), 1);
                assert_eq!(
                    display.bookmarks_divider_calls.get(),
                    usize::from(bookmarks_open),
                    "收藏夹侧栏收起时不得向宿主要分隔条 (open={bookmarks_open}, mirror={mirror})"
                );
            }
        }
    }
}

#[test]
fn view_builds_with_no_tabs() {
    let display = FakeDisplay::default();
    let state = State {
        tabs: Tabs::default(),
        ..State::default()
    };
    let _el = view(
        &display,
        &state,
        None,
        0.7,
        Length::Fill,
        Border::default(),
        false,
    );
    assert_eq!(display.tab_divider_calls.get(), 1);
    assert_eq!(display.bookmarks_divider_calls.get(), 0);
}

/// 查找条打开时视图照常构建:空查找词、有查找词、没有匹配三种状态,不影响页签 / 分隔条向宿主的调用次数。
#[test]
fn view_builds_with_the_find_bar_in_every_state() {
    for (query, matched) in [
        ("", None),
        ("abc", None),
        ("abc", Some(false)),
        ("abc", Some(true)),
    ] {
        let display = FakeDisplay::default();
        let mut state = state_with(false);
        state.find_open_bar();
        state.find_set_query(query.into());
        if let Some(m) = matched {
            state.find_apply_result(query, m);
        }
        let _el: Element<'_, crate::Message, Theme, Renderer> = view(
            &display,
            &state,
            Some(7),
            0.7,
            Length::Fill,
            Border::default(),
            false,
        );
        assert_eq!(display.tab_divider_calls.get(), 1);
    }
}

#[test]
fn view_builds_with_suggestions_and_find_bar_together() {
    let display = FakeDisplay::default();
    let mut state = state_with(true);
    state.set_addr_focused(true);
    state.autocomplete.domains = vec!["baidu.com".into(), "bilibili.com".into()];
    state.tabs.set_addr_buffer("b".into());
    state.suggest_addresses();
    state.step_addr_suggestion(false);
    state.find_open_bar();
    let count = state.autocomplete.suggestions.len();
    assert!(count > 0);
    assert_eq!(
        state.addr_suggestions_extra_px(2.0),
        count as f32 * State::addr_suggestion_row_px() + 2.0
    );
    let _el = view(
        &display,
        &state,
        Some(7),
        0.7,
        Length::Fill,
        Border::default(),
        false,
    );
    assert_eq!(display.bookmarks_divider_calls.get(), 1);
}

#[test]
fn view_builds_for_every_agent_state() {
    let display = FakeDisplay::default();
    let mut state = State::with_initial_url("https://a.com");
    let tab = state.active_webview_id().expect("active tab");
    for agent in [
        AgentState::Idle,
        AgentState::Operating,
        AgentState::AwaitingUser,
        AgentState::UserTakingOver,
    ] {
        state.set_agent_state(tab, agent);
        let _el: Element<'_, crate::Message, Theme, Renderer> = view(
            &display,
            &state,
            Some(7),
            0.7,
            Length::Fill,
            Border::default(),
            false,
        );
    }
}

fn unavailable(retrying: bool) -> BrowserAvailability {
    BrowserAvailability::Unavailable {
        reason_key: "engine.framework_missing".into(),
        detail: "/x/Frameworks".into(),
        retrying,
    }
}

#[test]
fn unavailable_state_shows_retry_and_no_blank_content() {
    use crate::view::unavailable_body;
    // Ready keeps the transparent webview placeholder (no overlay).
    assert!(unavailable_body(&BrowserAvailability::Ready, "en", 1.2).is_none());
    // Unavailable always renders a body, with or without tabs, in every locale.
    for locale in ["en", "zh-CN"] {
        assert!(unavailable_body(&unavailable(false), locale, 1.2).is_some());
        assert!(unavailable_body(&unavailable(true), locale, 1.2).is_some());
    }
    for tabs_empty in [false, true] {
        let display = FakeDisplay {
            availability: unavailable(false),
            ..FakeDisplay::default()
        };
        let state = if tabs_empty {
            State {
                tabs: Tabs::default(),
                ..State::default()
            }
        } else {
            State::with_initial_url("https://a.com")
        };
        let _el: Element<'_, crate::Message, Theme, Renderer> = view(
            &display,
            &state,
            None,
            0.7,
            Length::Fill,
            Border::default(),
            false,
        );
    }
}

#[test]
fn every_reason_key_has_a_translation_in_both_locales() {
    use crate::i18n::t;
    for key in [
        "engine.unavailable_title",
        "engine.framework_missing",
        "engine.framework_unreadable",
        "engine.helper_missing",
        "engine.profile_newer",
        "engine.profile_corrupt",
        "engine.init_failed",
        "engine.retry",
        "engine.retrying",
    ] {
        for locale in ["en", "zh-CN"] {
            let text = t(key, "<<fallback>>", locale);
            assert_ne!(text, "<<fallback>>", "{key} missing in {locale}");
        }
    }
}

#[test]
fn retry_emits_retry_engine_once_per_click() {
    use crate::Message;
    use crate::view::retry_press;
    assert!(matches!(
        retry_press(&unavailable(false)),
        Some(Message::RetryEngine)
    ));
    // Once a retry is in flight the button has no message: a second click cannot fire.
    assert!(retry_press(&unavailable(true)).is_none());
    assert!(retry_press(&BrowserAvailability::Ready).is_none());
}

#[test]
fn scope_badge_shows_global_vs_project() {
    use crate::view::scope_badge_text;
    assert_eq!(scope_badge_text(None, None, "en"), "Global");
    assert_eq!(
        scope_badge_text(Some(7), Some("Acme"), "en"),
        "Project: Acme"
    );
    // 项目名取不到时仍然是项目徽标,不退回 Global(否则会误导"清理"的范围)。
    assert_eq!(scope_badge_text(Some(7), None, "en"), "Project: #7");
    assert_eq!(scope_badge_text(None, None, "zh-CN"), "全局");
    assert_eq!(
        scope_badge_text(Some(7), Some("Acme"), "zh-CN"),
        "项目:Acme"
    );
}

#[test]
fn home_bookmark_group_titles_stay_distinct_without_names() {
    use crate::view::project_group_title;
    let home = |pid| project_group_title(pid, None, None, "en");
    assert_eq!(home(7), "Project: #7");
    assert_ne!(home(7), home(8));
    assert_eq!(
        project_group_title(7, None, Some("Acme".into()), "en"),
        "Acme"
    );
    // 项目页内只有一组,取不到名字沿用原文案。
    assert_eq!(
        project_group_title(7, Some(7), None, "en"),
        "Project bookmarks"
    );
}

#[test]
fn view_builds_with_scope_menu_confirm_and_notice_open() {
    for (menu, confirm, notice) in [
        (true, false, false),
        (true, true, false),
        (false, false, true),
        (true, true, true),
    ] {
        let display = FakeDisplay::default();
        let mut state = state_with(false);
        state.test_set_scope_ui(menu, confirm, notice);
        let _el: Element<'_, crate::Message, Theme, Renderer> = view(
            &display,
            &state,
            Some(7),
            0.7,
            Length::Fill,
            Border::default(),
            false,
        );
    }
}

#[test]
fn a_host_that_locks_input_offers_to_take_over_while_the_agent_drives() {
    use crate::AgentState::*;
    use crate::view::strip_spec;
    let button = |state, locks| {
        strip_spec(state, locks).map(|(action, red)| (action.map(|(key, ..)| key), red))
    };
    assert_eq!(button(Idle, true), None);
    assert_eq!(
        button(Operating, true),
        Some((Some("agent.take_control"), true))
    );
    assert_eq!(
        button(AwaitingUser, true),
        Some((Some("agent.resume"), true))
    );
    assert_eq!(
        button(UserTakingOver, true),
        Some((Some("agent.resume"), true))
    );
    assert_eq!(button(Operating, false), Some((None, false)));
    assert_eq!(
        button(UserTakingOver, false),
        Some((Some("agent.resume"), false))
    );
}
