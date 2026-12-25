//! Agent 面板状态:会话/页签集合 + 交互态 + 发件箱(S6c-1)。

use crate::adapter::{AgentHostEvent, AgentRequest};
use crate::restore::RestoredSession;
use crate::tabs::{CommandPhase, SessionTab, TabBackend};
use crate::update::{Message, forward_events};
use dozer_model::AgentKind;
use dozer_panel_host::{Notice, NoticeOutbox};
use dozer_panel_term::model::TerminalModel;
use dozer_panel_term::osc::OscScanner;
use std::collections::HashMap;

/// 从 `Workspace` 搬出的 Agent 面板自有状态。
pub struct AgentPanelState {
    pub(crate) stream_owners: HashMap<usize, u64>,
    pub(crate) stream_epochs: HashMap<usize, u64>,
    pub(crate) stream_versions: HashMap<usize, (u64, u64)>,
    pub(crate) stream_errors: HashMap<usize, String>,
    pub stream_status: HashMap<usize, crate::stream::Status>,
    pub tabs: Vec<SessionTab>,
    /// 由"恢复会话"打开的页签:`tab_id -> conversation_id`,用于再次点击时
    /// 直接切回已打开的页签而不是重复恢复。
    pub restored_conversations: HashMap<usize, String>,
    /// 当前显示的 tab 在 `tabs` 中的位置(不是 `tab_id`)。
    pub active: usize,
    pub next_tab_id: usize,
    /// 发起新建会话(create+attach)期间的转发任务句柄暂存区,
    /// `Attached` 到达时取出、装进新建的 `SessionTab`。
    pub pending: HashMap<usize, tokio::task::JoinHandle<()>>,
    /// 终端 tab 栏溢出下拉的悬浮锚点。
    pub term_tab_overflow_anchor: Option<(f32, f32)>,
    pub agent_picker_open: bool,
    /// 等用户确认关闭的会话 id(按 id 而非下标记住)。
    pub pending_close_tab: Option<String>,
    pub picked_agent: Option<dozer_model::AgentKind>,
    /// 一次性提示(错误等)发件箱,由产品排空成 Toast。
    pub outbox: NoticeOutbox,
    /// 需要产品执行的请求(原生菜单等)。
    pub requests: Vec<AgentRequest>,
    /// 需要产品跟随处理的跨面板事件。
    pub host_events: Vec<AgentHostEvent>,
}

impl AgentPanelState {
    pub fn new() -> Self {
        Self {
            stream_owners: HashMap::new(),
            stream_epochs: HashMap::new(),
            stream_versions: HashMap::new(),
            stream_status: HashMap::new(),
            stream_errors: HashMap::new(),
            tabs: Vec::new(),
            restored_conversations: HashMap::new(),
            active: 0,
            next_tab_id: 0,
            pending: HashMap::new(),
            term_tab_overflow_anchor: None,
            agent_picker_open: false,
            pending_close_tab: None,
            picked_agent: None,
            outbox: NoticeOutbox::default(),
            requests: Vec::new(),
            host_events: Vec::new(),
        }
    }

    pub fn adopt_connections(
        &mut self,
        sessions: Vec<(dozer_model::SessionInfo, crate::stream::Connection)>,
        handle: &tokio::runtime::Handle,
        emit: impl Fn(Message) + Clone + Send + 'static,
    ) {
        for (info, connection) in sessions {
            crate::stream::adopt(self, info, connection, handle, emit.clone());
        }
    }
    pub fn take_outbox(&mut self) -> Vec<Notice> {
        self.outbox.take()
    }

    pub fn take_requests(&mut self) -> Vec<AgentRequest> {
        std::mem::take(&mut self.requests)
    }

    pub fn take_host_events(&mut self) -> Vec<AgentHostEvent> {
        std::mem::take(&mut self.host_events)
    }

    pub fn tab_by_id_mut(&mut self, id: usize) -> Option<&mut SessionTab> {
        self.tabs.iter_mut().find(|t| t.tab_id == id)
    }

    pub fn tab_by_id(&self, id: usize) -> Option<&SessionTab> {
        self.tabs.iter().find(|t| t.tab_id == id)
    }

    /// 记住某个页签是恢复哪条会话打开的。
    pub fn mark_restored_tab(&mut self, tab_id: usize, conversation_id: String) {
        self.restored_conversations.insert(tab_id, conversation_id);
    }

    /// 这条会话的恢复页签还在建(会话未 attach,页签列表里还没有它)。
    pub fn restore_pending(&self, conversation_id: &str) -> bool {
        self.restored_conversations.iter().any(|(tab_id, cid)| {
            cid == conversation_id
                && self
                    .pending
                    .get(tab_id)
                    .is_some_and(|task| !task.is_finished())
        })
    }

    /// 该会话是否已在某个页签里运行(agent 还没退出);有则返回页签下标供直接切换。
    /// 除了本面板恢复过的页签,也认 hook 上报的转写路径(手工在终端里
    /// `resume` 同一会话时,文件名 stem 就是 conversation_id)。
    pub fn restored_tab_index(&self, conversation_id: &str) -> Option<usize> {
        self.tabs.iter().position(|t| {
            // CLI 已退出、只剩 shell 的页签不算在运行,恢复时另开新页签。
            if !t.alive || t.command_phase == CommandPhase::Exited {
                return false;
            }
            if self
                .restored_conversations
                .get(&t.tab_id)
                .is_some_and(|cid| cid == conversation_id)
            {
                return true;
            }
            t.transcript_path
                .as_deref()
                .and_then(|p| std::path::Path::new(p).file_stem())
                .and_then(|s| s.to_str())
                .is_some_and(|stem| stem == conversation_id)
        })
    }

    pub fn active_app_cursor_mode(&self) -> bool {
        self.tabs
            .get(self.active)
            .is_some_and(|t| t.model.app_cursor_mode())
    }

    pub fn active_selection_text(&self) -> Option<String> {
        self.tabs
            .get(self.active)
            .and_then(|t| t.model.selection_text())
    }

    /// 在 UI 线程把已 attach 的恢复素材装配成页签，并开始转发后续事件。
    pub fn adopt_restored(
        &mut self,
        sessions: Vec<RestoredSession>,
        handle: &tokio::runtime::Handle,
        emit: impl Fn(Message) + Clone + Send + 'static,
    ) {
        for RestoredSession {
            info,
            snapshot,
            events,
        } in sessions
        {
            let tab_id = self.next_tab_id;
            self.next_tab_id += 1;
            let mut model = TerminalModel::new(80, 24);
            model.set_answer_dynamic_color(info.agent == AgentKind::Opencode);
            let _ = model.feed(&snapshot);
            let forwarder = handle.spawn(forward_events(tab_id, events, emit.clone()));
            let mut tab = SessionTab {
                agent_state: info.agent_state,
                agent: info.agent,
                transcript_path: info.transcript_path.clone(),
                info,
                model,
                alive: true,
                tab_id,
                forwarder,
                osc: OscScanner::new(),
                cwd: None,
                last_exit: None,
                command_phase: Default::default(),
                llm_model: None,
                permission_mode: None,
                last_activity: None,
                workspace_override: None,
                backend: TabBackend::Daemon,
            };
            tab.ingest_osc(&snapshot);
            // 接回来的会话早过了首个提示符;快照可能已丢了命令开始标记,
            // 之后的"命令结束"仍应认作 agent 退出。
            if tab.command_phase == CommandPhase::Fresh {
                tab.command_phase = CommandPhase::Running;
            }
            self.tabs.push(tab);
        }
    }
}

impl Default for AgentPanelState {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for AgentPanelState {
    fn drop(&mut self) {
        for tab in &self.tabs {
            tab.forwarder.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dozer_model::{AgentState, SessionEvent, SessionInfo};

    fn restored(
        id: &str,
        snapshot: &[u8],
    ) -> (
        RestoredSession,
        tokio::sync::mpsc::UnboundedSender<SessionEvent>,
    ) {
        let (events_tx, events) = tokio::sync::mpsc::unbounded_channel();
        (
            RestoredSession {
                info: SessionInfo {
                    id: id.into(),
                    name: id.into(),
                    command: "sh".into(),
                    cwd: "/tmp".into(),
                    alive: true,
                    created_ms: 0,
                    agent_state: AgentState::Idle,
                    transcript_path: None,
                    project_id: Some(7),
                    agent: AgentKind::Unknown,
                },
                snapshot: snapshot.to_vec(),
                events,
            },
            events_tx,
        )
    }

    #[tokio::test]
    async fn adopt_restored_builds_one_tab_per_session_with_distinct_ids_and_the_snapshot_fed() {
        let (one, _) = restored("one", b"hello");
        let (two, _) = restored("two", b"world");
        let mut state = AgentPanelState::new();
        state.adopt_restored(vec![one, two], &tokio::runtime::Handle::current(), |_| {});
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(
            (
                state.tabs[0].tab_id,
                state.tabs[1].tab_id,
                state.next_tab_id
            ),
            (0, 1, 2)
        );
        assert_eq!(state.tabs[0].model.visible_lines()[0][0].ch, 'h');
        assert_eq!(state.tabs[1].model.visible_lines()[0][0].ch, 'w');
    }

    #[tokio::test]
    async fn adopt_restored_forwards_later_events_to_the_right_tab() {
        let (session, events) = restored("one", b"");
        let messages = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let received = std::sync::Arc::clone(&messages);
        let mut state = AgentPanelState::new();
        state.adopt_restored(
            vec![session],
            &tokio::runtime::Handle::current(),
            move |message| received.lock().unwrap().push(message),
        );
        events
            .send(SessionEvent::Output(b"later".to_vec()))
            .unwrap();
        tokio::task::yield_now().await;
        assert_eq!(
            messages.lock().unwrap().as_slice(),
            &[Message::Output {
                tab_id: 0,
                bytes: b"later".to_vec()
            }]
        );
    }

    #[tokio::test]
    async fn adopt_restored_with_no_sessions_leaves_the_state_empty() {
        let mut state = AgentPanelState::new();
        state.adopt_restored(Vec::new(), &tokio::runtime::Handle::current(), |_| {});
        assert!(state.tabs.is_empty());
        assert_eq!(state.next_tab_id, 0);
    }

    #[tokio::test]
    async fn a_tab_whose_cli_exited_is_not_reused_for_resume() {
        const PROMPT: &[u8] = b"\x1b]133;D;0\x07";
        const START: &[u8] = b"\x1b]133;C\x07";
        let (session, _events) = restored("one", b"");
        let mut state = AgentPanelState::new();
        state.adopt_restored(vec![session], &tokio::runtime::Handle::current(), |_| {});
        state.mark_restored_tab(0, "conv".into());
        // 全新页签:首个提示符不算 CLI 退出(恢复命令还没敲进去)。
        state.tabs[0].command_phase = CommandPhase::Fresh;
        state.tabs[0].ingest_osc(PROMPT);
        assert_eq!(state.restored_tab_index("conv"), Some(0));
        state.tabs[0].ingest_osc(START);
        assert_eq!(state.restored_tab_index("conv"), Some(0));
        state.tabs[0].ingest_osc(PROMPT);
        assert_eq!(state.restored_tab_index("conv"), None);
        // 之后跑别的命令,也不算这条会话又在运行。
        state.tabs[0].ingest_osc(START);
        assert_eq!(state.restored_tab_index("conv"), None);
    }

    #[tokio::test]
    async fn an_exit_is_noticed_even_if_the_snapshot_lost_the_start_mark() {
        let (session, _events) = restored("one", b"agent screen");
        let mut state = AgentPanelState::new();
        state.adopt_restored(vec![session], &tokio::runtime::Handle::current(), |_| {});
        state.mark_restored_tab(0, "conv".into());
        state.tabs[0].ingest_osc(b"\x1b]133;D;0\x07");
        assert_eq!(state.restored_tab_index("conv"), None);
    }
}
