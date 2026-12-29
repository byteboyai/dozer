//! Task execution requests, polling lifetime and project/task/revision routing.
use super::todo_detail_file;
use super::todo_links;
use super::*;
use crate::extensions::{git_log, toast, todo};

/// 弹窗开着时多久重算一次关联区。要读仓库,所以比任务列表的轮询慢。
const DETAIL_LINKS_REFRESH: std::time::Duration = std::time::Duration::from_secs(5);

/// `computing` 是还没算完的那条任务:同一条不叠着算(换了任务照常算)。
fn detail_links_due(
    open_id: Option<i64>,
    computing: Option<i64>,
    since_last: std::time::Duration,
) -> bool {
    open_id.is_some() && open_id != computing && since_last >= DETAIL_LINKS_REFRESH
}

impl App {
    /// 由任务列表的轮询带着调用:到点就重算打开着的弹窗的关联区。
    pub(crate) fn todo_detail_refresh_links_if_due(&mut self) {
        let open_id = self
            .active_workspace()
            .and_then(|ws| ws.todo.detail_open_id());
        let computing = self
            .detail_links_task
            .as_ref()
            .filter(|(_, task)| !task.is_finished())
            .map(|(id, _)| *id);
        if detail_links_due(open_id, computing, self.last_detail_links_fetch.elapsed()) {
            self.todo_detail_fetch_links();
        }
    }

    /// 打开任务详情弹窗:先本地记下 `idx`(弹窗定位/后续"处理"要用),再
    /// 异步拉 `GetTodoDetail`。RPC 结果经专门的 `Message::TodoDetailLoaded`
    /// 落地——`todo::Message::Mutated` 那条通用刷新链路只刷 `items`/
    /// `categories`,不携带回合数据,不能复用。
    pub(crate) fn todo_detail_open(&mut self, idx: usize, group: Vec<i64>) {
        if self
            .active_workspace()
            .and_then(|ws| ws.todo.items().get(idx))
            .is_none()
        {
            return;
        }
        self.with_focused_project(|ws, _io| {
            ws.todo.open_detail(idx, Vec::new());
            ws.todo.set_detail_group(group);
        });
        self.todo_detail_fetch();
    }

    /// 从别的面板打开某任务的详情(Git Log 点提交所属的任务)。
    pub(crate) fn todo_detail_open_by_id(&mut self, todo_id: i64) {
        self.show_panel(PanelKind::Todo);
        let found = self
            .active_workspace()
            .and_then(|ws| ws.todo.items().iter().position(|t| t.id == todo_id));
        if let Some(idx) = found {
            self.todo_detail_open(idx, vec![todo_id]);
            return;
        }
        // 列表还没载入过(或没刷到):先记下,载入后再开。
        let Some(project_id) = self.active_project_id else {
            return;
        };
        let service = crate::host_adapters::services::services_for(&self.client).todo;
        let handle = self.handle.clone();
        let proxy = self.proxy.clone();
        let emit = move |m: todo::Message| {
            let _ = proxy.send_event(Message::Todo(m));
        };
        self.with_focused_project(|ws, _io| {
            ws.todo.request_open(todo_id);
            todo::request_todos_refresh(&ws.todo.requests, project_id, &service, &handle, emit);
        });
    }

    /// 任务列表载入后,打开此前要求打开的那条。`project_id` 是这条结果所属的
    /// 项目;期间用户切走了就放弃,不在别的项目上弹窗。
    pub(crate) fn todo_detail_open_pending(&mut self, project_id: i64) {
        let mut ready = None;
        self.with_project(project_id, |ws, _io| ready = ws.todo.take_open_ready());
        let Some(id) = ready.filter(|_| self.active_project_id == Some(project_id)) else {
            return;
        };
        let found = self
            .active_workspace()
            .and_then(|ws| ws.todo.items().iter().position(|t| t.id == id));
        if let Some(idx) = found {
            self.todo_detail_open(idx, vec![id]);
        }
    }

    /// 后台算当前弹窗任务的关联(会话、提交、未提交改动),不阻塞弹窗打开。
    fn todo_detail_fetch_links(&mut self) {
        let Some((project_id, repo)) = self.todo_detail_repo() else {
            return;
        };
        let Some(item) = self
            .active_workspace()
            .and_then(|ws| ws.todo.items().get(ws.todo.detail_open_idx()?))
        else {
            return;
        };
        let (todo_id, created_ms) = (item.id, item.created_ms);
        let text = item.text.clone();
        let want_uncommitted = !item.done
            && matches!(
                item.work_state,
                Some(dozer_model::TodoWorkState::InProgress | dozer_model::TodoWorkState::Review)
            );
        let service = crate::host_adapters::services::services_for(&self.client).todo;
        let proxy = self.proxy.clone();
        self.last_detail_links_fetch = std::time::Instant::now();
        let task = self.handle.spawn(async move {
            // 旧 dozerd 不认识这个请求:按没有时段处理,提交说明里的编号照样能认。
            let intervals = service
                .list_work_intervals(todo_id)
                .await
                .unwrap_or_default();
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            // 读不到(旧 dozerd)按没有复核处理。
            let reviews = service
                .list_commit_reviews(project_id, Some(todo_id))
                .await
                .unwrap_or_default();
            let requirement_reviews = service
                .list_requirement_reviews(todo_id)
                .await
                .unwrap_or_default();
            let query = todo_links::LinkQuery {
                todo_id,
                created_ms,
                intervals,
                now_ms,
                want_uncommitted,
                reviews,
                text,
                requirement_reviews,
            };
            let Ok(links) =
                tokio::task::spawn_blocking(move || todo_links::collect(&repo, query)).await
            else {
                return;
            };
            let mut links = links;
            let targets = crate::panel_registry::link_targets();
            links.restrict(targets.git_log, targets.conversations);
            let _ = proxy.send_event(Message::Todo(todo::Message::DetailLinksLoaded(
                project_id, todo_id, links,
            )));
        });
        self.detail_links_task = Some((todo_id, task));
    }

    /// 点击关联区的提交:关弹窗、切到 Git Log 并选中它。只认当前关联区里列出的提交。
    pub(crate) fn todo_detail_open_commit(&mut self, sha: &str) {
        let listed = self
            .active_workspace()
            .and_then(|ws| ws.todo.detail_links.as_ref())
            .is_some_and(|links| links.lists(sha));
        let Ok(oid) = sha.parse::<bytegit::CommitId>() else {
            return;
        };
        if !listed {
            return;
        }
        self.todo_message(todo::Message::DetailClose);
        self.show_panel(PanelKind::GitLog);
        // 面板原本就开着时 `show_panel` 不做任何事,这里补一次同步。
        self.sync_git_log_to_active_project();
        if self.git_log.select_when_loaded(oid) {
            self.update(Message::GitLog(git_log::Message::SelectCommit(oid)));
        }
    }

    /// 点击关联区的会话:关弹窗、切到对话面板打开它。
    pub(crate) fn todo_detail_open_session(
        &mut self,
        conversation_id: String,
        agent: dozer_model::AgentKind,
    ) {
        let listed = self
            .active_workspace()
            .and_then(|ws| ws.todo.detail_links.as_ref())
            .is_some_and(|links| {
                links
                    .sessions
                    .iter()
                    .any(|s| s.conversation_id.as_deref() == Some(conversation_id.as_str()))
            });
        if !listed {
            return;
        }
        self.todo_message(todo::Message::DetailClose);
        self.show_panel(PanelKind::Conversations);
        self.update(Message::Conversations(
            crate::extensions::conversations::Message::SessionOpen(conversation_id, agent),
        ));
    }

    /// 拉当前弹窗任务的回合与执行状态(打开、上下条切换共用)。
    fn todo_detail_fetch(&mut self) {
        self.todo_detail_fetch_links();
        let Some((project_id, id, has_conversation, nonce)) =
            self.active_workspace().and_then(|ws| {
                let idx = ws.todo.detail_open_idx()?;
                let item = ws.todo.items().get(idx)?;
                Some((
                    item.project_id,
                    item.id,
                    item.assigned_agent.is_some() || item.dispatch_session_id.is_some(),
                    ws.todo.detail_nonce,
                ))
            })
        else {
            return;
        };
        // 没被指派过、也没有派发会话的任务,详情只是看全文,没有回合/执行状态可拉。
        if !has_conversation {
            return;
        }
        let handle = self.handle.clone();
        let client = self.client.clone();
        let proxy = self.proxy.clone();
        let watch = handle.spawn(async move {
            let mut running = false;
            let capabilities = client.runtime_capabilities().await;
            if capabilities.as_ref().is_ok_and(|c| c.task_execution_state) {
                match client.get_todo_execution(id).await {
                    Ok(info) => {
                        running = info.as_ref().is_some_and(|i| {
                            matches!(
                                i.status,
                                dozer_model::TaskExecutionStatus::Running
                                    | dozer_model::TaskExecutionStatus::Queued
                            )
                        });
                        let _ = proxy.send_event(Message::TodoExecutionLoaded(
                            project_id,
                            id,
                            nonce,
                            Ok(info),
                        ));
                    }
                    Err(e) => {
                        let _ = proxy.send_event(Message::TodoExecutionLoaded(
                            project_id,
                            id,
                            nonce,
                            Err(e.to_string()),
                        ));
                    }
                }
            }
            match client.get_todo_detail(id).await {
                Ok((_, turns)) => {
                    let _ =
                        proxy.send_event(Message::TodoDetailLoaded(project_id, id, nonce, turns));
                }
                Err(e) => {
                    // 详情弹窗已经打开(空回合),读取失败时用户只会看到一片空白。
                    let _ = proxy.send_event(Message::Toast(toast::Message::Push {
                        scope: todo::LOG,
                        level: toast::Level::Error,
                        text: dozer_model::LocalizedText::keyed(
                            crate::i18n::HOST_OWNER,
                            "toast.todo_detail_load_failed",
                            "Could not load task details: {error}",
                        )
                        .with_arg("error", e.to_string()),
                        key: None,
                    }));
                }
            }
            while running {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                match client.get_todo_execution(id).await {
                    Ok(info) => {
                        running = info.as_ref().is_some_and(|i| {
                            matches!(
                                i.status,
                                dozer_model::TaskExecutionStatus::Running
                                    | dozer_model::TaskExecutionStatus::Queued
                            )
                        });
                        let _ = proxy.send_event(Message::TodoExecutionLoaded(
                            project_id,
                            id,
                            nonce,
                            Ok(info),
                        ));
                    }
                    Err(e) => {
                        let _ = proxy.send_event(Message::TodoExecutionLoaded(
                            project_id,
                            id,
                            nonce,
                            Err(e.to_string()),
                        ));
                        break;
                    }
                }
                if !running && let Ok((_, turns)) = client.get_todo_detail(id).await {
                    let _ =
                        proxy.send_event(Message::TodoDetailLoaded(project_id, id, nonce, turns));
                }
            }
        });
        self.with_project(project_id, |ws, _| {
            ws.todo.set_detail_watch(watch.abort_handle())
        });
    }

    /// 详情弹窗上一条/下一条导航:先让 `todo::update` 切任务,切成了再补拉数据。
    pub(crate) fn todo_detail_navigate(&mut self, delta: isize) {
        let open_id = |app: &Self| app.active_workspace()?.todo.detail_open_id();
        let before = open_id(self);
        self.todo_message(todo::Message::DetailNavigate(delta));
        if open_id(self) != before {
            self.todo_detail_fetch();
        }
    }

    /// 当前项目 id 与根目录。
    fn todo_detail_repo(&self) -> Option<(i64, std::path::PathBuf)> {
        let project = self.active_workspace()?.project.as_ref()?;
        Some((project.id, std::path::PathBuf::from(&project.path)))
    }

    /// 详情弹窗内点击本地路径:后台做目录内校验与有界读取。
    pub(crate) fn todo_detail_open_file(&mut self, raw: String, line: Option<usize>) {
        let Some((project_id, repo)) = self.todo_detail_repo() else {
            return;
        };
        let locale = self.locale.active_locale();
        let text = |key: &str, fallback: &str| {
            crate::i18n::panel_text("dozer.todo", key, fallback, locale)
        };
        let notices = todo_detail_file::Notices {
            not_found: text("detail.file.not_found", "File not found in this project"),
            too_large: text(
                "detail.file.too_large",
                "File is too large to preview inline",
            ),
            binary: text(
                "detail.file.binary",
                "Binary or non-text file; open it in the preview panel",
            ),
            unreadable: text("detail.file.unreadable", "File could not be read"),
            unsupported_type: text(
                "detail.file.unsupported_type",
                "This file type is not shown inline; open it in the preview panel",
            ),
        };
        let mut seq = None;
        self.with_project(project_id, |ws, _| seq = Some(ws.todo.begin_detail_file()));
        let Some(seq) = seq else {
            return;
        };
        let proxy = self.proxy.clone();
        self.handle.spawn_blocking(move || {
            let view = todo_detail_file::load(&repo, &raw, line, notices);
            let _ = proxy.send_event(Message::Todo(todo::Message::DetailFileLoaded(
                project_id, seq, view,
            )));
        });
    }

    /// 核对正文引用的路径哪些存在(存在的才在网页上显示为可点)。
    pub(crate) fn todo_detail_check_paths(&mut self, paths: Vec<String>) {
        let Some((project_id, repo)) = self.todo_detail_repo() else {
            return;
        };
        let Some(todo_id) = self
            .active_workspace()
            .and_then(|ws| ws.todo.detail_open_id())
        else {
            return;
        };
        let proxy = self.proxy.clone();
        self.handle.spawn_blocking(move || {
            let found = todo_detail_file::existing_paths(&repo, paths);
            let _ = proxy.send_event(Message::Todo(todo::Message::DetailPathsChecked(
                project_id, todo_id, found,
            )));
        });
    }

    /// "在预览面板打开"当前文件:关弹窗、切到 Files 面板,带行号定位。
    pub(crate) fn todo_detail_open_in_preview(&mut self) {
        let Some(file) = self
            .active_workspace()
            .and_then(|ws| ws.todo.detail_file.as_ref())
            .filter(|f| !f.abs_path.is_empty())
        else {
            return;
        };
        let path = std::path::PathBuf::from(&file.abs_path);
        let line = file.line;
        self.todo_message(todo::Message::DetailClose);
        // `panel_select` 对已选中的面板是收起,先判断两侧。
        if self.left_view != PanelKind::Files && self.right_view != PanelKind::Files {
            self.panel_select(PanelKind::Files);
            // 不是用户按住图标,别让它进入拖拽待定。
            self.rail_drag = None;
        }
        self.preview_open_path_at(path, line);
    }

    /// 详情弹窗"处理"按钮:乐观插入已经在 `todo::update`(`DetailReplySubmit`
    /// 分支)做过,这里只管发 `ProcessTodoNow` RPC 并在结果回来后用服务端
    /// 权威回合列表刷新。耗时可能到 10 分钟,走 `handle.spawn` 不阻塞 UI。
    pub(crate) fn todo_detail_process(&mut self) {
        let Some((project_id, id, mut nonce, reply_text)) =
            self.active_workspace().and_then(|ws| {
                let idx = ws.todo.detail_open_idx()?;
                let item = ws.todo.items().get(idx)?;
                Some((item.project_id, item.id, ws.todo.detail_nonce, {
                    let draft = ws.todo.detail_reply_draft().trim();
                    (!draft.is_empty()).then(|| draft.to_string())
                }))
            })
        else {
            return;
        };
        nonce = nonce.wrapping_add(1);
        self.with_project(project_id, |ws, _| {
            ws.todo.detail_nonce = nonce;
            ws.todo.detail_processing = true;
            ws.todo.detail_execution_error = None;
            ws.todo.detail_reply_draft.clear();
        });
        let client = self.client.clone();
        let proxy = self.proxy.clone();
        let watch = self.handle.spawn(async move {
            let outcome: Result<(), String> = async {
                if client
                    .runtime_capabilities()
                    .await
                    .map_err(|e| e.to_string())?
                    .task_execution_state
                {
                    // One key per deliberate user action. A transport timeout is never replayed.
                    let key = uuid::Uuid::new_v4().to_string();
                    let mut execution = client
                        .start_todo_execution(id, reply_text.as_deref(), Some(&key))
                        .await
                        .map_err(|e| e.to_string())?;
                    loop {
                        let running = matches!(
                            execution.status,
                            dozer_model::TaskExecutionStatus::Running
                                | dozer_model::TaskExecutionStatus::Queued
                        );
                        let _ = proxy.send_event(Message::TodoExecutionLoaded(
                            project_id,
                            id,
                            nonce,
                            Ok(Some(execution)),
                        ));
                        if !running {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        let Some(next) = client
                            .get_todo_execution(id)
                            .await
                            .map_err(|e| e.to_string())?
                        else {
                            return Err("Execution state unavailable".into());
                        };
                        execution = next;
                    }
                } else {
                    client
                        .process_todo_now(id, reply_text.as_deref())
                        .await
                        .map_err(|e| e.to_string())?;
                }
                Ok(())
            }
            .await;
            if let Ok((_, turns)) = client.get_todo_detail(id).await {
                let _ = proxy.send_event(Message::TodoDetailLoaded(project_id, id, nonce, turns));
            }
            if let Err(error) = outcome {
                let _ = proxy.send_event(Message::TodoExecutionLoaded(
                    project_id,
                    id,
                    nonce,
                    Err(error),
                ));
            }
        });
        self.with_project(project_id, |ws, _| {
            ws.todo.set_detail_watch(watch.abort_handle())
        });
    }
}

#[cfg(test)]
mod pending_open_tests {
    use std::sync::Arc;

    use dozer_services::TodoService;

    use super::detail_links_due;
    use crate::extensions::todo;
    use crate::service_fakes::FakeTodo;

    fn item(id: i64) -> dozer_model::TodoInfo {
        serde_json::from_value(serde_json::json!({
            "id": id, "project_id": 1, "text": "t", "done": false, "rank": 0, "created_ms": 0,
        }))
        .unwrap()
    }

    /// 走真实的刷新路径:结果包在 `AsyncResult` 信封里,被后一次请求顶掉的结果
    /// 会被丢弃——只有被接受的那次列表能决定任务在不在。
    /// 弹窗开着时,别的 agent 交了复核、或正文改了,不用关掉重开。
    #[test]
    fn open_detail_links_are_refetched_after_the_interval() {
        use std::time::Duration;
        assert!(!detail_links_due(Some(1), None, Duration::from_secs(4)));
        assert!(detail_links_due(Some(1), None, Duration::from_secs(5)));
        assert!(!detail_links_due(None, None, Duration::from_secs(60)));
        assert!(!detail_links_due(Some(1), Some(1), Duration::from_secs(60)));
        assert!(detail_links_due(Some(2), Some(1), Duration::from_secs(60)));
    }

    #[test]
    fn a_requested_task_resolves_on_the_accepted_list() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        for (wanted, expected) in [(2, Some(2)), (9, None)] {
            let service: Arc<dyn TodoService> = Arc::new(FakeTodo::ok(vec![item(2)], vec![]));
            let mut ws = todo::WorkspaceState::default();
            ws.request_open(wanted);
            let fetch = |ws: &todo::WorkspaceState| {
                let (tx, rx) = std::sync::mpsc::channel();
                todo::request_todos_refresh(&ws.requests, 1, &service, rt.handle(), move |m| {
                    let _ = tx.send(m);
                });
                rx.recv().unwrap()
            };
            let superseded = fetch(&ws);
            let accepted = fetch(&ws);
            let apply = |ws: &mut todo::WorkspaceState, msg| {
                todo::update(ws, msg, 1, &service, rt.handle(), |_| {});
            };
            apply(&mut ws, superseded);
            assert_eq!(ws.take_open_ready(), None);
            assert!(ws.outbox.take().is_empty(), "被顶掉的结果不能报任务不存在");
            apply(&mut ws, accepted);
            assert_eq!(ws.take_open_ready(), expected);
            assert_eq!(ws.outbox.take().len(), usize::from(expected.is_none()));
        }
    }
}
