use crate::{
    Message,
    adapter::*,
    fakes::{FakeConversation, FakeSummary, FakeTodoSource, conversation_row},
    review::ReviewEntry,
    snapshot::{ReviewPaneState, ReviewSource, review_pane_state},
    state::WorkspaceState,
    update::{self, UpdateCtx},
};
use dozer_model::{
    AgentKind, SessionRow, SummaryJobInfo, SummaryJobStatus, SummaryTrigger, TurnRecord,
};
use dozer_services::{
    BoxFuture, ConversationRows, ConversationService, ServiceError, ServiceErrorKind,
    SummaryService,
};
use std::{
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
const TIMEOUT: Duration = Duration::from_secs(3);
fn format_time(last: u64) -> String {
    format!("t{last}")
}
fn agent_color(_: AgentKind) -> String {
    "#47DEF0".into()
}
struct Fixture {
    rt: tokio::runtime::Runtime,
    conversation: Arc<dyn ConversationService>,
    summary: Arc<dyn SummaryService>,
    todos: Option<Arc<dyn ConversationTodoSource>>,
    caps: ConversationsCapabilities,
}
impl Fixture {
    fn new(
        conversation: impl ConversationService + 'static,
        summary: impl SummaryService + 'static,
    ) -> Self {
        Self {
            rt: tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap(),
            conversation: Arc::new(conversation),
            summary: Arc::new(summary),
            todos: None,
            caps: ConversationsCapabilities::all(),
        }
    }
    fn ctx(&self) -> UpdateCtx<'_> {
        UpdateCtx {
            project_id: 7,
            project_path: Path::new("/tmp/p"),
            conversation: &self.conversation,
            summary: &self.summary,
            handle: self.rt.handle(),
            caps: self.caps,
            locale: "zh-CN",
            now_ms: 200,
            format_time: &format_time,
            agent_color: &agent_color,
            todos: self.todos.clone(),
        }
    }
    fn send(&self, state: &mut WorkspaceState, msg: Message) -> mpsc::Receiver<Message> {
        let (tx, rx) = mpsc::channel();
        update::update(state, msg, &self.ctx(), move |m| {
            tx.send(m).unwrap();
        });
        rx
    }
}
pub(crate) fn apply(state: &mut WorkspaceState, msg: Message) {
    Fixture::new(FakeConversation::default(), FakeSummary::default()).send(state, msg);
}
fn row(cid: &str) -> SessionRow {
    let (c, s) = conversation_row(cid, "标题");
    SessionRow::from_row(&c, s.as_ref())
}
fn state() -> WorkspaceState {
    let mut state = WorkspaceState::default();
    apply(
        &mut state,
        Message::SessionsRefreshed(7, Ok(vec![row("a"), row("b")])),
    );
    state
}
fn turn(index: i64, text: &str) -> TurnRecord {
    serde_json::from_value(serde_json::json!({"turn_index":index,"role":"human","content":text,"thinking":false,"ts":null,"tokens_in":0,"tokens_out":0,"tokens_cache_read":0,"tokens_cache_write":0})).unwrap()
}
fn entries(text: &str) -> Vec<ReviewEntry> {
    vec![ReviewEntry::Human { text: text.into() }]
}
fn open(f: &Fixture, state: &mut WorkspaceState, cid: &str) {
    let rx = f.send(state, Message::SessionOpen(cid.into(), AgentKind::Claude));
    f.send(state, rx.recv_timeout(TIMEOUT).unwrap());
}
fn snapshot(state: &WorkspaceState) -> Option<String> {
    state.review_snapshot().lock().unwrap().clone()
}
#[test]
fn opening_a_row_loads_turns_and_publishes_a_snapshot_with_summary_fields() {
    let fake = FakeConversation::default().with_turns("a", vec![turn(0, "hello")]);
    let f = Fixture::new(fake.clone(), FakeSummary::default());
    let mut state = state();
    state.sessions.as_mut().unwrap()[0].summary = Some("总结".into());
    open(&f, &mut state, "a");
    let json: serde_json::Value = serde_json::from_str(&snapshot(&state).unwrap()).unwrap();
    assert_eq!(json["summary_title"], "标题");
    assert_eq!(json["summary_text"], "总结");
    assert_eq!(json["summaries_enabled"], true);
    assert_eq!(
        state.review.as_ref().unwrap().summary_time.as_deref(),
        Some("t0")
    );
    assert_eq!(json["agent_color"], "#47DEF0");
    assert_eq!(state.review.as_ref().unwrap().entries, entries("hello"));
    assert_eq!(fake.calls(), vec!["get_conversation_turns(a,-1,200)"]);
}
#[test]
fn summary_progress_refreshes_the_open_page_in_place() {
    let f = Fixture::new(
        FakeConversation::default().with_turns("a", vec![turn(0, "hello")]),
        FakeSummary::default(),
    );
    let mut state = state();
    open(&f, &mut state, "a");
    f.send(&mut state, Message::ReviewTraceLoaded);
    assert!(!state.take_review_refresh(), "首次打开靠导航取数据");
    let nonce = state.review.as_ref().unwrap().nonce;
    f.send(
        &mut state,
        Message::SummaryGenerateFinished(
            7,
            "a".into(),
            Err(crate::i18n::keyed(
                "summary_cancelled",
                "Summary task cancelled",
            )),
        ),
    );
    assert!(state.take_review_refresh());
    assert!(!state.take_review_refresh(), "标记只取一次");
    assert_eq!(state.review.as_ref().unwrap().nonce, nonce);
    let json: serde_json::Value = serde_json::from_str(&snapshot(&state).unwrap()).unwrap();
    assert_eq!(json["summary_error"], "总结任务已取消");
}

#[test]
fn restore_conversation_requests_the_host_to_open_the_agent_tab() {
    let f = Fixture::new(FakeConversation::default(), FakeSummary::default());
    let mut state = state();
    open(&f, &mut state, "a");
    apply(
        &mut state,
        Message::RestoreConversation("a".into(), AgentKind::Claude),
    );
    assert_eq!(
        state.take_requests(),
        vec![ConversationsRequest::RestoreConversation {
            conversation_id: "a".into(),
            agent: AgentKind::Claude,
        }]
    );
}

/// 网页按 `has_more` 决定要不要显示"加载更多";游标是最后一个回合号,
/// 不是折叠后的条目数。
#[test]
fn load_more_continues_after_the_last_turn_and_refreshes_in_place() {
    // 两页:首页满 200 个回合(最后一个回合号 398),后面还有一个。
    let turns: Vec<_> = (0..201).map(|i| turn(i * 2, &format!("t{i}"))).collect();
    let fake = FakeConversation::default().with_turns("a", turns);
    let f = Fixture::new(fake.clone(), FakeSummary::default());
    let mut state = state();
    open(&f, &mut state, "a");
    f.send(&mut state, Message::ReviewTraceLoaded);
    let has_more = |state: &WorkspaceState| {
        let json: serde_json::Value = serde_json::from_str(&snapshot(state).unwrap()).unwrap();
        json["has_more"].as_bool().unwrap()
    };
    assert!(has_more(&state));
    let nonce = state.review.as_ref().unwrap().nonce;

    let rx = f.send(&mut state, Message::DetailLoadMore);
    f.send(&mut state, rx.recv_timeout(TIMEOUT).unwrap());
    assert_eq!(
        fake.calls().last().unwrap(),
        "get_conversation_turns(a,398,200)"
    );
    assert_eq!(state.review.as_ref().unwrap().entries.len(), 201);
    assert!(!has_more(&state));
    // 原地重取,不整页重新导航(否则滚动位置回到顶部)。
    assert_eq!(state.review.as_ref().unwrap().nonce, nonce);
    assert!(state.take_review_refresh());
}
#[test]
fn a_short_page_has_nothing_more_to_load() {
    let fake = FakeConversation::default().with_turns("a", vec![turn(0, "only")]);
    let f = Fixture::new(fake.clone(), FakeSummary::default());
    let mut state = state();
    open(&f, &mut state, "a");
    let json: serde_json::Value = serde_json::from_str(&snapshot(&state).unwrap()).unwrap();
    assert_eq!(json["has_more"], false);
    f.send(&mut state, Message::DetailLoadMore);
    assert_eq!(fake.calls().len(), 1);
}
#[test]
fn stale_review_results_for_another_source_are_dropped_and_do_not_touch_the_snapshot() {
    let f = Fixture::new(
        FakeConversation::default().with_turns("b", vec![turn(0, "B")]),
        FakeSummary::default(),
    );
    let mut state = state();
    open(&f, &mut state, "b");
    let before = snapshot(&state);
    let nonce = state.review_nonce;
    f.send(
        &mut state,
        Message::ReviewLoaded {
            source: ReviewSource::Conversation("a".into()),
            append: false,
            result: Ok(vec![turn(0, "A")]),
        },
    );
    assert_eq!(snapshot(&state), before);
    assert_eq!(state.review_nonce, nonce);
}
#[test]
fn opening_a_row_that_vanished_from_the_list_does_nothing() {
    let fake = FakeConversation::default();
    let f = Fixture::new(fake.clone(), FakeSummary::default());
    let mut state = state();
    let rx = f.send(
        &mut state,
        Message::SessionOpen("gone".into(), AgentKind::Claude),
    );
    assert!(state.review.is_none());
    assert!(rx.recv_timeout(Duration::from_millis(10)).is_err());
    assert!(fake.calls().is_empty());
}
type PendingTurns = (String, tokio::sync::oneshot::Sender<Vec<TurnRecord>>);
struct DelayedConversation {
    ready: mpsc::Sender<PendingTurns>,
}
impl ConversationService for DelayedConversation {
    fn get_conversation_turns(
        &self,
        cid: String,
        _after: i64,
        _limit: u32,
    ) -> BoxFuture<'_, Result<Vec<TurnRecord>, ServiceError>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.ready.send((cid, tx)).unwrap();
        Box::pin(async move { Ok(rx.await.unwrap()) })
    }
    fn list_conversations_with_summaries(
        &self,
        _cwd: String,
        _agent: Option<AgentKind>,
        _limit: u32,
        _offset: u32,
    ) -> BoxFuture<'_, Result<ConversationRows, ServiceError>> {
        Box::pin(async { Ok(vec![]) })
    }
}
fn delayed() -> (Fixture, mpsc::Receiver<PendingTurns>) {
    let (tx, rx) = mpsc::channel();
    (
        Fixture::new(DelayedConversation { ready: tx }, FakeSummary::default()),
        rx,
    )
}
#[test]
fn two_quick_opens_show_only_the_last_one_even_if_the_first_result_arrives_last() {
    let (f, ready) = delayed();
    let mut state = state();
    let a = f.send(
        &mut state,
        Message::SessionOpen("a".into(), AgentKind::Claude),
    );
    let (cid, finish_a) = ready.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(cid, "a");
    let b = f.send(
        &mut state,
        Message::SessionOpen("b".into(), AgentKind::Claude),
    );
    let (_, finish_b) = ready.recv_timeout(TIMEOUT).unwrap();
    finish_b.send(vec![turn(0, "B")]).unwrap();
    f.send(&mut state, b.recv_timeout(TIMEOUT).unwrap());
    let before = snapshot(&state);
    finish_a.send(vec![turn(0, "A")]).unwrap();
    f.send(&mut state, a.recv_timeout(TIMEOUT).unwrap());
    assert_eq!(state.current_conversation_id(), Some("b"));
    assert_eq!(snapshot(&state), before);
    assert_eq!(state.review.as_ref().unwrap().entries, entries("B"));
}
#[test]
fn append_finishing_after_switch_is_dropped_even_if_the_source_is_reopened() {
    let (f, ready) = delayed();
    let mut state = state();
    let a = f.send(
        &mut state,
        Message::SessionOpen("a".into(), AgentKind::Claude),
    );
    ready
        .recv_timeout(TIMEOUT)
        .unwrap()
        .1
        .send((0..200).map(|i| turn(i, "first")).collect())
        .unwrap();
    f.send(&mut state, a.recv_timeout(TIMEOUT).unwrap());
    let append = f.send(&mut state, Message::DetailLoadMore);
    let (_, finish_append) = ready.recv_timeout(TIMEOUT).unwrap();
    let b = f.send(
        &mut state,
        Message::SessionOpen("b".into(), AgentKind::Claude),
    );
    ready
        .recv_timeout(TIMEOUT)
        .unwrap()
        .1
        .send(vec![turn(0, "B")])
        .unwrap();
    f.send(&mut state, b.recv_timeout(TIMEOUT).unwrap());
    let reopened = f.send(
        &mut state,
        Message::SessionOpen("a".into(), AgentKind::Claude),
    );
    ready
        .recv_timeout(TIMEOUT)
        .unwrap()
        .1
        .send(vec![turn(0, "fresh A")])
        .unwrap();
    f.send(&mut state, reopened.recv_timeout(TIMEOUT).unwrap());
    let before = snapshot(&state);
    finish_append.send(vec![turn(200, "old append")]).unwrap();
    f.send(&mut state, append.recv_timeout(TIMEOUT).unwrap());
    assert_eq!(snapshot(&state), before);
}
#[test]
fn review_load_failure_sets_the_error_and_the_pane_state_is_ready_not_loading() {
    let f = Fixture::new(
        FakeConversation::default().failing_turn_reads(ServiceErrorKind::Rejected, "boom"),
        FakeSummary::default(),
    );
    let mut state = state();
    open(&f, &mut state, "a");
    assert!(
        state
            .review
            .as_ref()
            .unwrap()
            .error
            .as_ref()
            .unwrap()
            .contains("boom")
    );
    assert_eq!(
        review_pane_state(state.review.as_ref()),
        ReviewPaneState::Ready
    );
}
#[test]
fn summary_generate_is_ignored_without_the_capability() {
    let fake = FakeSummary::default();
    let f = Fixture::new(FakeConversation::default(), fake.clone());
    let mut state = state();
    let mut ctx = f.ctx();
    ctx.caps = ConversationsCapabilities::default();
    update::update(
        &mut state,
        Message::SummaryGenerate("a".into(), AgentKind::Claude),
        &ctx,
        |_| {},
    );
    assert!(!state.summary_generating("a"));
    assert!(fake.calls().is_empty());
}
#[test]
fn summary_generate_twice_submits_once() {
    let fake = FakeSummary::default();
    let f = Fixture::new(FakeConversation::default(), fake.clone());
    let mut state = state();
    let _first = f.send(
        &mut state,
        Message::SummaryGenerate("a".into(), AgentKind::Claude),
    );
    let _second = f.send(
        &mut state,
        Message::SummaryGenerate("a".into(), AgentKind::Claude),
    );
    for _ in 0..100 {
        if !fake.calls().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(fake.calls(), vec!["submit_summary_job(a,true)"]);
    assert!(state.summary_generating("a"));
}
fn job(status: SummaryJobStatus, error: Option<&str>) -> SummaryJobInfo {
    SummaryJobInfo {
        job_id: 1,
        conversation_id: "a".into(),
        source_session_id: None,
        trigger: SummaryTrigger::Manual,
        provider: AgentKind::Claude,
        requested_model: None,
        source_revision: "r".into(),
        pipeline_version: "v".into(),
        generation: 1,
        status,
        attempt: 1,
        error_kind: None,
        error_detail: error.map(str::to_owned),
        created_ts_ms: 0,
        updated_ts_ms: 0,
        phase: None,
    }
}
fn summary_messages(summary: FakeSummary, conversation: FakeConversation) -> Vec<Message> {
    summary_messages_with_requests(summary, conversation, Default::default())
}
fn summary_messages_with_requests(
    summary: FakeSummary,
    conversation: FakeConversation,
    requests: dozer_panel_host::RequestTrackers,
) -> Vec<Message> {
    use dozer_panel_host::RequestTokenWrapExt;
    let f = Fixture::new(conversation, summary);
    let (tx, rx) = mpsc::channel();
    let emit = requests
        .scope(Some(7))
        .wrap(move |msg| tx.send(msg).unwrap(), Message::AsyncResult);
    f.rt.block_on(crate::summary::run_summary_job(
        crate::summary::SummaryJobCtx {
            summary: f.summary.clone(),
            conversation: f.conversation.clone(),
            requests,
            project_id: 7,
            cwd: Path::new("/tmp/p").into(),
            conversation_id: "a".into(),
            poll_interval: Duration::from_millis(1),
        },
        emit,
    ));
    rx.try_iter().collect()
}
fn summary_error(summary: FakeSummary, conversation: FakeConversation) -> String {
    let messages = summary_messages(summary, conversation);
    match messages.into_iter().last().unwrap().result_payload() {
        Message::SummaryGenerateFinished(_, _, Err(error)) => crate::i18n::render(&error, "en"),
        other => panic!("{other:?}"),
    }
}
#[test]
fn summary_submit_failure_maps_to_the_legacy_text() {
    assert_eq!(
        summary_error(
            FakeSummary::default()
                .with_submission(Err(ServiceError::new(ServiceErrorKind::Rejected, "boom"))),
            FakeConversation::default()
        ),
        "⚠ Failed to submit summary task: boom"
    );
}
#[test]
fn summary_failed_with_detail_maps_to_the_legacy_text() {
    assert_eq!(
        summary_error(
            FakeSummary::default()
                .with_jobs(vec![Ok(Some(job(SummaryJobStatus::Failed, Some("bad"))))]),
            FakeConversation::default()
        ),
        "⚠ Failed to generate summary: bad"
    );
}
#[test]
fn summary_failed_without_detail_maps_to_the_legacy_text() {
    assert_eq!(
        summary_error(
            FakeSummary::default().with_jobs(vec![Ok(Some(job(SummaryJobStatus::Failed, None)))]),
            FakeConversation::default()
        ),
        "⚠ Failed to generate summary"
    );
}
#[test]
fn summary_cancelled_maps_to_the_legacy_text() {
    assert_eq!(
        summary_error(
            FakeSummary::default()
                .with_jobs(vec![Ok(Some(job(SummaryJobStatus::Cancelled, None)))]),
            FakeConversation::default()
        ),
        "Summary task cancelled"
    );
}
#[test]
fn summary_missing_job_maps_to_the_legacy_text() {
    assert_eq!(
        summary_error(FakeSummary::default(), FakeConversation::default()),
        "Summary task not found, please retry"
    );
}
#[test]
fn summary_poll_failure_maps_to_the_legacy_text() {
    assert_eq!(
        summary_error(
            FakeSummary::default().with_jobs(vec![Err(ServiceError::new(
                ServiceErrorKind::Rejected,
                "boom"
            ))]),
            FakeConversation::default()
        ),
        "Failed to query summary: boom"
    );
}
#[test]
fn summary_success_refresh_failure_maps_to_the_legacy_text() {
    assert_eq!(
        summary_error(
            FakeSummary::default()
                .with_jobs(vec![Ok(Some(job(SummaryJobStatus::Succeeded, None)))]),
            FakeConversation::failing(ServiceErrorKind::Rejected, "boom")
        ),
        "Summary generated, but refreshing sessions failed: boom"
    );
}
fn refresh_messages(state: &WorkspaceState) -> Vec<Message> {
    let mut c = conversation_row("a", "new title");
    c.0.title = "new title".into();
    summary_messages_with_requests(
        FakeSummary::default().with_jobs(vec![Ok(Some(job(SummaryJobStatus::Succeeded, None)))]),
        FakeConversation::default().with_rows(vec![c]),
        state.requests.clone(),
    )
}
#[test]
fn summary_success_refreshes_the_list_and_reopens_the_open_detail() {
    let f = Fixture::new(
        FakeConversation::default().with_turns("a", vec![turn(0, "unchanged")]),
        FakeSummary::default(),
    );
    let mut state = state();
    open(&f, &mut state, "a");
    let before = state.review.as_ref().unwrap().entries.clone();
    // Delivery uses the receiving workspace's request identity, as production does.
    for msg in refresh_messages(&state) {
        f.send(&mut state, msg);
    }
    assert_eq!(state.sessions().unwrap()[0].display_title, "new title");
    assert_eq!(
        state.review.as_ref().unwrap().summary_title.as_deref(),
        Some("new title")
    );
    assert_eq!(state.review.as_ref().unwrap().entries, before);
    assert!(snapshot(&state).unwrap().contains("new title"));
}
#[test]
fn summary_finishing_after_the_detail_changed_does_not_clobber_the_new_detail() {
    let f = Fixture::new(
        FakeConversation::default().with_turns("b", vec![turn(0, "B")]),
        FakeSummary::default(),
    );
    let mut state = state();
    open(&f, &mut state, "b");
    let before = snapshot(&state);
    for msg in refresh_messages(&state) {
        f.send(&mut state, msg);
    }
    assert_eq!(state.current_conversation_id(), Some("b"));
    assert_eq!(snapshot(&state), before);
}
#[test]
fn agent_filter_open_pushes_a_request_instead_of_opening_a_menu() {
    let mut state = state();
    apply(&mut state, Message::AgentFilterOpen { at: (2., 3.) });
    assert!(!state.agent_picker_open());
    assert_eq!(
        state.take_requests(),
        vec![ConversationsRequest::ShowAgentFilter {
            at: (2., 3.),
            current: None,
            present: vec![AgentKind::Claude]
        }]
    );
    assert!(state.take_requests().is_empty());
}
#[test]
fn agent_filter_select_resets_paging_and_closes() {
    let mut state = state();
    state.pages = 9;
    state.agent_picker_open = true;
    apply(
        &mut state,
        Message::AgentFilterSelect(Some(AgentKind::Claude)),
    );
    assert_eq!(state.pages, 0);
    assert!(!state.agent_picker_open);
    assert_eq!(state.agent_filter(), Some(AgentKind::Claude));
}
#[test]
fn search_submit_resets_paging() {
    let mut state = state();
    state.pages = 9;
    apply(&mut state, Message::SearchInput("中文".into()));
    apply(&mut state, Message::SearchSubmit);
    assert_eq!(state.pages, 0);
    assert_eq!(state.search, "中文");
}
#[test]
fn document_loaded_marks_only_the_current_nonce() {
    let f = Fixture::new(
        FakeConversation::default().with_turns("a", vec![turn(0, "A")]),
        FakeSummary::default(),
    );
    let mut state = state();
    state.review_nonce = u64::MAX;
    open(&f, &mut state, "a");
    assert_eq!(state.review_nonce, 0);
    state.review.as_mut().unwrap().nonce = 12;
    apply(&mut state, Message::ReviewTraceLoaded);
    assert_eq!(state.review.as_ref().unwrap().loaded_nonce, Some(12));
}
#[test]
fn sessions_refresh_failure_keeps_the_old_list_and_notifies_once_per_cooldown() {
    let mut state = state();
    let err = || {
        Message::SessionsRefreshed(
            7,
            Err(ServiceError::new(ServiceErrorKind::Protocol, "boom")),
        )
    };
    apply(&mut state, err());
    apply(&mut state, err());
    assert_eq!(state.sessions().unwrap().len(), 2);
    assert_eq!(state.take_outbox().len(), 1);
    // NoticeOutbox accepts a clock: expiration must preserve the legacy sixty-second cooldown.
    let mut outbox = dozer_panel_host::NoticeOutbox::default();
    let now = std::time::Instant::now();
    let text = crate::i18n::keyed("e", "boom");
    outbox.push_keyed_cooldown(dozer_panel_host::NoticeLevel::Error, text.clone(), "k", now);
    outbox.take();
    outbox.push_keyed_cooldown(
        dozer_panel_host::NoticeLevel::Error,
        text,
        "k",
        now + Duration::from_secs(60),
    );
    assert_eq!(outbox.take().len(), 1);
}
use byteui::interaction::icons::IconKind;
use iced_widget::core::{Border, Color, Element, Length};
#[derive(Default)]
struct Display {
    messages: Mutex<Vec<Message>>,
}
fn space<'a>() -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    iced_widget::Space::new().into()
}
impl PanelDisplay<Message> for Display {
    fn wrap(&self, msg: Message) -> Message {
        self.messages.lock().unwrap().push(msg.clone());
        msg
    }
    fn locale(&self) -> &str {
        "zh-CN"
    }
    fn hover_progress(&self, _: ConvHover) -> f32 {
        0.
    }
    fn panel_head<'a>(
        &self,
        _: IconKind,
        _: String,
        actions: Option<Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>>,
    ) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
        actions.unwrap_or_else(space)
    }
    fn list_collapse_button<'a>(
        &self,
        _: String,
        _: String,
    ) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
        space()
    }
    fn tab_divider<'a>(&self) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
        space()
    }
    fn pane_style(&self, _: ConversationsPane) -> PaneStyle {
        PaneStyle {
            padding: 0.into(),
            gap: 4.,
            background: None,
            header_padding: 0.into(),
            line_height: 1.2,
        }
    }
    fn agent_icon(
        &self,
        _: AgentKind,
        _: Color,
    ) -> Element<'static, Message, iced_widget::Theme, iced_renderer::Renderer> {
        space()
    }
    fn agent_icon_color(&self, _: AgentKind) -> Color {
        Color::WHITE
    }
    fn relative_time(&self, last: u64, now: u64) -> String {
        format!("zh-CN:{last}:{now}")
    }
    fn menu_item<'a>(
        &self,
        _: Option<Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>>,
        _: String,
        _: Color,
        _: Option<Message>,
    ) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
        space()
    }
    fn menu_shell<'a>(
        &self,
        _: Vec<Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>>,
    ) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
        space()
    }
}
#[derive(Default)]
struct Todos(Mutex<usize>);
impl LinkedTodos for Todos {
    fn linked_text(&self, _: &str) -> Option<String> {
        *self.0.lock().unwrap() += 1;
        Some("关联待办".into())
    }
}
#[test]
fn list_view_hides_linked_todos_without_the_capability() {
    let state = state();
    let host = Display::default();
    let todos = Todos::default();
    let _view = crate::view::conversations_list(
        &host,
        &state,
        &todos,
        ConversationsCapabilities::default(),
        Length::Fill,
        Border::default(),
    );
    assert_eq!(*todos.0.lock().unwrap(), 0);
    let _enabled = crate::view::conversations_list(
        &host,
        &state,
        &todos,
        ConversationsCapabilities::all(),
        Length::Fill,
        Border::default(),
    );
    assert_eq!(*todos.0.lock().unwrap(), 2);
}
#[test]
fn review_pane_hides_the_generate_button_without_the_capability() {
    let f = Fixture::new(FakeConversation::default(), FakeSummary::default());
    let mut state = state();
    open(&f, &mut state, "a");
    let host = Display::default();
    let _view = crate::view::review_pane(
        &state,
        &host,
        ConversationsCapabilities::default(),
        Length::Fill,
        Border::default(),
    );
    assert!(
        !host
            .messages
            .lock()
            .unwrap()
            .iter()
            .any(|m| matches!(m, Message::SummaryGenerate(..)))
    );
    let _enabled = crate::view::review_pane(
        &state,
        &host,
        ConversationsCapabilities::all(),
        Length::Fill,
        Border::default(),
    );
    assert!(
        host.messages
            .lock()
            .unwrap()
            .iter()
            .any(|m| matches!(m, Message::SummaryGenerate(..)))
    );
}
#[test]
fn approved_search_focus_round_trips_and_builds_the_list_view() {
    let mut state = state();
    state.set_search_focused(true);
    assert!(state.search_focused());
    let host = Display::default();
    let _view = crate::view::conversations_list(
        &host,
        &state,
        &Todos::default(),
        ConversationsCapabilities::all(),
        Length::Fill,
        Border::default(),
    );
}
#[test]
fn degenerate_states_build_without_panicking() {
    let host = Display::default();
    let todos = Todos::default();
    let f = Fixture::new(FakeConversation::default(), FakeSummary::default());
    let mut state = WorkspaceState::default();
    for rows in [None, Some(vec![]), Some(vec![row(&"标题".repeat(10000))])] {
        state.sessions = rows;
        let _list = crate::view::conversations_list(
            &host,
            &state,
            &todos,
            ConversationsCapabilities::all(),
            Length::Fill,
            Border::default(),
        );
        let _detail = crate::view::review_pane(
            &state,
            &host,
            ConversationsCapabilities::all(),
            Length::Fill,
            Border::default(),
        );
    }
    state.sessions = Some(vec![row("a")]);
    open(&f, &mut state, "a");
    for error in [None, Some("failed".into())] {
        state.review.as_mut().unwrap().error = error;
        let _detail = crate::view::review_pane(
            &state,
            &host,
            ConversationsCapabilities::all(),
            Length::Fill,
            Border::default(),
        );
    }
}
#[test]
fn summary_errors_resolve_through_the_panel_owner_in_chinese() {
    let text = crate::i18n::keyed_args(
        "summary_submit_failed",
        "⚠ Failed to submit summary task: {error}",
        &[("error", "boom")],
    );
    assert_eq!(
        crate::i18n::render(&text, "zh-CN"),
        "⚠ 提交总结任务失败: boom"
    );
}
#[test]
fn successful_current_load_wraps_the_nonce_and_keeps_snapshot_and_spec_valid() {
    let f = Fixture::new(
        FakeConversation::default().with_turns("a", vec![turn(0, "A")]),
        FakeSummary::default(),
    );
    let mut state = state();
    state.review_nonce = u64::MAX;
    open(&f, &mut state, "a");
    assert_eq!(state.review.as_ref().unwrap().nonce, 0);
    assert!(snapshot(&state).unwrap().contains("A"));
    let spec =
        crate::snapshot::review_webview_spec(state.review.as_ref(), "zh-CN", "dozer").unwrap();
    assert_eq!(spec.url, "dozer://review-trace/host.html?_r=0&locale=zh-CN");
    assert!(spec.park_offscreen);
    assert!(!spec.visible);
}
#[test]
fn summary_completion_from_a_closed_workspace_is_rejected_by_the_new_owner() {
    let f = Fixture::new(
        FakeConversation::default(),
        FakeSummary::default().with_submission(Err(ServiceError::new(
            ServiceErrorKind::Rejected,
            "old error",
        ))),
    );
    let mut old = state();
    let rx = f.send(
        &mut old,
        Message::SummaryGenerate("a".into(), AgentKind::Claude),
    );
    let result = rx.recv_timeout(TIMEOUT).unwrap();
    drop(old);
    let mut reopened = state();
    f.send(&mut reopened, result);
    assert!(reopened.summary_error("a").is_none());
    assert!(!reopened.summary_generating("a"));
    assert!(reopened.take_outbox().is_empty());
}
#[test]
fn a_failed_load_more_keeps_the_loaded_turns_and_only_reports() {
    let turns: Vec<_> = (0..200).map(|i| turn(i, "x")).collect();
    let fake = FakeConversation::default().with_turns("a", turns);
    let f = Fixture::new(fake, FakeSummary::default());
    let mut state = state();
    open(&f, &mut state, "a");
    f.send(&mut state, Message::ReviewTraceLoaded);
    let before = snapshot(&state);
    let shown = state.review.as_ref().unwrap().entries.len();
    state.take_review_refresh();

    f.send(
        &mut state,
        Message::ReviewLoaded {
            source: ReviewSource::Conversation("a".into()),
            append: true,
            result: Err("boom".into()),
        },
    );

    let rv = state.review.as_ref().unwrap();
    assert_eq!((rv.error.as_deref(), rv.entries.len()), (None, shown));
    assert_eq!(snapshot(&state), before);
    // 网页要换上新数据,"加载更多"按钮才会从忙碌中恢复。
    assert!(state.take_review_refresh());
    let notices = state.take_outbox();
    assert_eq!(notices.len(), 1);
    assert!(crate::i18n::render(&notices[0].text, "en").contains("boom"));
}

/// 任务 1(进行中),有一段工作时段记在对话 `cid` 上。
fn linked_fixture(cid: &str) -> Fixture {
    let todo = serde_json::from_value(serde_json::json!({
        "id": 1, "project_id": 7, "text": "任务1", "done": false, "rank": 0,
        "created_ms": 1, "work_state": "in_progress",
    }))
    .unwrap();
    let interval = serde_json::from_value(serde_json::json!({
        "todo_id": 1,
        "interval": {"session_id": null, "agent": null, "conversation_id": cid,
                     "started_ms": 1, "ended_ms": null},
    }))
    .unwrap();
    fixture_with(Ok((vec![todo], vec![interval])))
}

fn fixture_with(
    result: Result<
        (
            Vec<dozer_model::TodoInfo>,
            Vec<dozer_model::ProjectWorkInterval>,
        ),
        ServiceError,
    >,
) -> Fixture {
    let mut f = Fixture::new(
        FakeConversation::default()
            .with_turns("a", vec![turn(0, "hello")])
            .with_turns("b", vec![turn(0, "bye")]),
        FakeSummary::default(),
    );
    f.todos = Some(Arc::new(FakeTodoSource { result }));
    f
}

/// 打开对话后发出的两个异步结果:(回合, 关联任务)。
fn open_results(f: &Fixture, state: &mut WorkspaceState, cid: &str) -> (Message, Message) {
    let rx = f.send(state, Message::SessionOpen(cid.into(), AgentKind::Claude));
    let mut got = [
        rx.recv_timeout(TIMEOUT).unwrap(),
        rx.recv_timeout(TIMEOUT).unwrap(),
    ];
    let is_turns = |m: &Message| matches!(m.clone().result_payload(), Message::ReviewLoaded { .. });
    if !is_turns(&got[0]) {
        got.swap(0, 1);
    }
    let [turns, linked] = got;
    (turns, linked)
}

fn linked_json(state: &WorkspaceState) -> serde_json::Value {
    let json: serde_json::Value = serde_json::from_str(&snapshot(state).unwrap()).unwrap();
    json["linked_todos"].clone()
}

fn expected_link() -> serde_json::Value {
    serde_json::json!([{"todo_id": 1, "title": "任务1", "state": "in_progress"}])
}

#[test]
fn opening_a_conversation_puts_its_tasks_in_the_snapshot() {
    let f = linked_fixture("a");
    let mut state = state();
    let (turns, linked) = open_results(&f, &mut state, "a");
    f.send(&mut state, turns);
    f.send(&mut state, linked);
    f.send(&mut state, Message::ReviewTraceLoaded);
    assert_eq!(linked_json(&state), expected_link());
    assert!(state.take_review_refresh(), "页面已打开,要原地重取");
}

#[test]
fn tasks_arriving_before_the_turns_are_not_lost() {
    let f = linked_fixture("a");
    let mut state = state();
    let (turns, linked) = open_results(&f, &mut state, "a");
    f.send(&mut state, linked);
    assert_eq!(snapshot(&state), None, "回合没到之前还没有页面数据");
    f.send(&mut state, turns);
    assert_eq!(linked_json(&state), expected_link());
}

#[test]
fn a_late_result_for_another_conversation_is_ignored() {
    let f = linked_fixture("a");
    let mut state = state();
    let (_, stale) = open_results(&f, &mut state, "a");
    let (turns, _) = open_results(&f, &mut state, "b");
    f.send(&mut state, turns);
    // 去掉请求序号的外壳,只靠 source 判断。
    f.send(&mut state, stale.result_payload());
    assert_eq!(linked_json(&state), serde_json::Value::Null);
}

#[test]
fn switching_conversations_drops_the_previous_tasks() {
    let f = linked_fixture("a");
    let mut state = state();
    let (turns, linked) = open_results(&f, &mut state, "a");
    f.send(&mut state, turns);
    f.send(&mut state, linked);
    let (turns, linked) = open_results(&f, &mut state, "b");
    f.send(&mut state, turns);
    f.send(&mut state, linked);
    assert_eq!(linked_json(&state), serde_json::Value::Null);
}

#[test]
fn a_failing_source_leaves_the_detail_usable() {
    let f = fixture_with(Err(ServiceError::new(ServiceErrorKind::Rejected, "boom")));
    let mut state = state();
    let (turns, linked) = open_results(&f, &mut state, "a");
    f.send(&mut state, turns);
    f.send(&mut state, linked);
    assert_eq!(state.review.as_ref().unwrap().entries, entries("hello"));
    assert_eq!(linked_json(&state), serde_json::Value::Null);
    assert!(state.take_outbox().is_empty());
}

#[test]
fn without_a_source_nothing_is_requested() {
    let f = Fixture::new(
        FakeConversation::default().with_turns("a", vec![turn(0, "hello")]),
        FakeSummary::default(),
    );
    let mut state = state();
    let rx = f.send(
        &mut state,
        Message::SessionOpen("a".into(), AgentKind::Claude),
    );
    let first = rx.recv_timeout(TIMEOUT).unwrap();
    assert!(matches!(
        first.result_payload(),
        Message::ReviewLoaded { .. }
    ));
    assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn opening_a_listed_task_asks_the_host() {
    let f = linked_fixture("a");
    let mut state = state();
    let (turns, linked) = open_results(&f, &mut state, "a");
    f.send(&mut state, turns);
    f.send(&mut state, linked);
    f.send(&mut state, Message::OpenLinkedTodo(99));
    assert_eq!(state.take_requests(), vec![], "不在列表里的编号不认");
    f.send(&mut state, Message::OpenLinkedTodo(1));
    assert_eq!(
        state.take_requests(),
        vec![ConversationsRequest::OpenTodo(1)]
    );
}

#[test]
fn without_a_todo_panel_tasks_are_listed_but_not_openable() {
    let mut f = linked_fixture("a");
    f.caps.open_linked_todo = false;
    let mut state = state();
    let (turns, linked) = open_results(&f, &mut state, "a");
    f.send(&mut state, turns);
    f.send(&mut state, linked);
    let json: serde_json::Value = serde_json::from_str(&snapshot(&state).unwrap()).unwrap();
    assert_eq!(json["linked_todos"], expected_link());
    assert_eq!(json["linked_todos_static"], true);
    f.send(&mut state, Message::OpenLinkedTodo(1));
    assert_eq!(state.take_requests(), vec![]);
}

/// 新页面还没载入完就要刷新:发出去会落在上一页上,新页面因此拿不到。
/// 指令要留到页面报"已载入"之后。
#[test]
fn a_refresh_waits_until_the_new_page_has_loaded() {
    let f = linked_fixture("a");
    let mut state = state();
    let (turns, linked) = open_results(&f, &mut state, "a");
    f.send(&mut state, turns);
    f.send(&mut state, linked);
    assert!(!state.take_review_refresh());
    f.send(&mut state, Message::ReviewTraceLoaded);
    assert!(state.take_review_refresh());
    assert!(!state.take_review_refresh());
}
