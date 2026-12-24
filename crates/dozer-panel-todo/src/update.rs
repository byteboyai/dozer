//! Todo 面板 update 消息分发 + 日历日期纯函数。

use dozer_model::TodoInfo;
use dozer_panel_host::RequestTokenWrapExt;
use dozer_services::{ServiceErrorKind, TodoService};
use std::sync::Arc;

use super::*;

/// 本地时区无关的"今天" (年, 月, 日),用 `SystemTime::now()` 的 UTC 秒数
/// 经 `civil_from_days` 换算。只用于日历默认停在当前月,时区偏差一天内无感。
pub fn today_ymd() -> (i32, u32, u32) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = (secs / 86400) as i64;
    let (y, m, d) = civil_from_days(days);
    (y as i32, m, d)
}

/// 完成时间(毫秒) → "MM-DD"(SUCCESS 徽章用,只取月日)。
pub fn format_todo_month_day(ms: u64) -> String {
    let secs = ms / 1000;
    let days = (secs / 86400) as i64;
    let (_y, m, d) = civil_from_days(days);
    format!("{m:02}-{d:02}")
}

/// 公历 (年, 月, 日) → 自 1970-01-01 的天数(`civil_from_days` 的逆运算)。
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// 某月第一天是星期几(0 = 周日)。
pub fn first_weekday_of(y: i32, m: u32) -> u32 {
    (days_from_civil(y as i64, m, 1) + 4).rem_euclid(7) as u32
}

pub fn days_in_month(y: i32, m: u32) -> u32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    (days_from_civil(ny as i64, nm, 1) - days_from_civil(y as i64, m, 1)) as u32
}

/// 毫秒时间戳 → "YYYY-MM-DD"(详情弹窗的创建日期)。
pub fn format_todo_date(ms: u64) -> String {
    let days = (ms / 1000 / 86400) as i64;
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// 毫秒时间戳 → 本地时区的 "YYYY-MM-DD HH:MM"(详情弹窗的创建时间)。
/// 取不到本地时区时按 UTC。
pub fn format_todo_datetime(ms: u64) -> String {
    let t = (ms / 1000) as libc::time_t;
    // SAFETY: `localtime_r` 只写入我们传入的、已零初始化的 `tm`,线程安全。
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            let secs = ms / 1000;
            let (y, m, d) = civil_from_days((secs / 86400) as i64);
            let rem = secs % 86400;
            return format!(
                "{y:04}-{m:02}-{d:02} {:02}:{:02}",
                rem / 3600,
                rem % 3600 / 60
            );
        }
        tm
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

/// civil-from-days:把"自 1970-01-01 的天数"换算成 (年, 月, 日)。
/// 用 Hinnant 经典公式,范围覆盖 1970..=2100,足够"完成于"提示用。
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// 规范化并解析计划日期 `YYYY-MM-DD`(月/日允许缺前导零写法,输出时统一
/// 补零),返回 (年, 月, 日);解析失败返回 `None`。
pub fn parse_plan_date(s: &str) -> Option<(i32, u32, u32)> {
    let mut parts = s.split('-');
    let yy = parts.next()?;
    let mm = parts.next()?;
    let dd = parts.next()?;
    if parts.next().is_some() || yy.len() != 4 {
        return None;
    }
    let y: i32 = yy.parse().ok()?;
    let m: u32 = mm.trim().parse().ok()?;
    let d: u32 = dd.trim().parse().ok()?;
    if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
        return None;
    }
    Some((y, m, d))
}

/// 计划日期的存储格式 `YYYY-MM-DD`。
pub fn format_plan_date(y: i32, m: u32, d: u32) -> String {
    format!("{y:04}-{m:02}-{d:02}")
}

/// 界面上显示的日期:今年只显示 `MM-DD`,其他年份显示完整 `YYYY-MM-DD`。
pub fn display_plan_date(plan_date: Option<&str>, current_year: i32) -> String {
    match plan_date {
        None => "-".to_string(),
        Some(raw) => match parse_plan_date(raw) {
            Some((y, m, d)) if y == current_year => format!("{m:02}-{d:02}"),
            Some((y, m, d)) => format_plan_date(y, m, d),
            None => raw.to_string(),
        },
    }
}

/// 插入一条乐观新增项(置顶)并起闪光,返回它的临时 id。纯状态操作,便于单测。
pub fn insert_optimistic_todo(
    ws_state: &mut WorkspaceState,
    project_id: i64,
    task: &NewTask,
) -> i64 {
    let id = ws_state.alloc_optimistic_id();
    ws_state.items.insert(
        0,
        TodoInfo {
            id,
            project_id,
            text: task.text.clone(),
            done: false,
            paused: false,
            rank: 0,
            created_ms: 0,
            completed_at_ms: None,
            plan_date: task.plan_date.clone(),
            dispatch_session_id: None,
            dispatch_at_ms: None,
            category_id: task.category_id,
            assigned_agent: None,
            created_by: None,
            updated_by: None,
            work_state: None,
        },
    );
    ws_state.start_flash(0);
    id
}

/// 新增任务的共享逻辑:插入乐观项(置顶)、起闪光、异步落库。`AddSubmit`(原生
/// 草稿)与 `AddText`(webview 文本)共用。
fn submit_new_todo(
    ws_state: &mut WorkspaceState,
    mut task: NewTask,
    project_id: i64,
    service: &Arc<dyn TodoService>,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + Sync + 'static,
) {
    // 网页拿着的分类可能已经被删掉;分类列表还没到时原样带过去。
    if !ws_state.categories.is_empty()
        && task
            .category_id
            .is_some_and(|id| ws_state.categories.iter().all(|c| c.id != id))
    {
        task.category_id = None;
    }
    insert_optimistic_todo(ws_state, project_id, &task);
    let service = service.clone();
    handle.spawn(async move {
        let res = service
            .add_todo_with(
                project_id,
                task.text.clone(),
                task.category_id,
                task.plan_date.clone(),
            )
            .await;
        match res {
            Ok(()) => emit(Message::Mutated(Ok(()))),
            Err(e) => emit(Message::AddFailed(task, e.message)),
        }
    });
}

fn report_action_failed(ws_state: &mut WorkspaceState, error: &str) {
    ws_state.outbox.push(
        dozer_panel_host::NoticeLevel::Error,
        dozer_model::LocalizedText::keyed(
            TODO_OWNER,
            "error.action_failed",
            "Todo operation failed: {e}",
        )
        .with_arg("e", error.to_string()),
    );
}

/// 处理除 `DispatchToExisting` 之外的消息。`DispatchToExisting` 涉及终端
/// 会话读写,内核会先拦截,不会转发到这里。写操作(增/改/勾选/排序/计划
/// 日期/派发)一律走异步 `Client`,结果经 `Message::Loaded`/`Mutated`
/// 落回 `ws_state.items`。
/// 切换选中分类(`CategorySelect` 与拖拽松手当点击时的 `ReleaseAction::Select`
/// 共用):点一项加入/移除,空集即全部。过滤集合变化时前端按 `category_key`
/// 变化重置搜索关键词——搜索草稿/生效词由 webview 侧持有,这里只改选中态。
fn select_category(ws_state: &mut WorkspaceState, filter: CategoryFilter) {
    ws_state.toggle_category_filter(filter);
}

pub fn update(
    ws_state: &mut WorkspaceState,
    msg: Message,
    project_id: i64,
    service: &Arc<dyn TodoService>,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + Sync + 'static,
) {
    let mut msg = msg;
    while let Message::AsyncResult(token, inner) = msg {
        if token.scope() != &dozer_panel_host::scope_of(Some(project_id))
            || !ws_state.requests.accepts(&token)
        {
            return;
        }
        msg = *inner;
    }
    // 详情弹窗里的菜单:选中项先收起菜单,再换成卡片上同一条写入消息往下走。
    let msg = match msg {
        Message::DetailSetStatus(target) => {
            ws_state.detail_menu = None;
            match ws_state.detail_open {
                Some(idx) => Message::StatusPick(idx, target),
                None => return,
            }
        }
        Message::DetailSetCategory(category_id) => {
            ws_state.detail_menu = None;
            match ws_state.detail_open.and_then(|i| ws_state.items.get(i)) {
                Some(item) => Message::SetCategory(item.id, category_id),
                None => return,
            }
        }
        Message::DetailSetDate(day) => {
            ws_state.detail_menu = None;
            match ws_state.detail_open {
                Some(idx) => Message::CalendarPick(idx, day),
                None => return,
            }
        }
        other => other,
    };
    if matches!(
        &msg,
        Message::CategoryDragRelease(_)
            | Message::CategoryNewChild(_)
            | Message::CategoryNewSibling(_)
            | Message::CategoryDelete(_)
            | Message::CategoryRenameSubmit
            | Message::CategoryMoveSibling(..)
            | Message::SetCategory(..)
    ) {
        ws_state.requests.invalidate("categories");
        ws_state.requests.invalidate("todos");
    }
    if matches!(
        &msg,
        Message::StatusPick(..)
            | Message::CalendarPick(..)
            | Message::Toggle(_)
            | Message::AddTask(_)
            | Message::EditText(..)
            | Message::ReorderTo { .. }
    ) {
        ws_state.requests.invalidate("todos");
    }
    let emit = ws_state
        .requests
        .scope(Some(project_id))
        .wrap(emit, Message::AsyncResult);
    match msg {
        Message::AsyncResult(..) => unreachable!("nested async result"),
        // 卡片悬停由内核 `App::update` 拦截转发到 `set_hover`,不会到这。
        Message::Hover(_, _) => {}
        // footbar"清空列表"按钮:弹出确认框,不直接清空。
        Message::ClearListRequest => ws_state.clear_confirm = true,
        Message::ClearListCancel => ws_state.clear_confirm = false,
        // 确认弹窗"清空":清空本身尚未实现,先收起弹窗,仅占位。
        Message::ClearListConfirm => ws_state.clear_confirm = false,
        // `TextInputMenuOpen` 由内核拦截映射为右键菜单,不进这里。
        Message::TextInputMenuOpen(_) => {}
        // `ToggleListCollapse` 由内核拦截映射为列表列收起/展开,不进这里。
        Message::ToggleListCollapse => {}
        Message::Loaded(todos) => {
            // 详情弹窗按下标指着某个任务:列表重载(改状态会重排)后按 id 找回,
            // 任务没了就关弹窗。
            let open_id = ws_state
                .detail_open
                .and_then(|i| ws_state.items.get(i))
                .map(|item| item.id);
            ws_state.items = todos;
            ws_state.prune_source_filters();
            if let Some(id) = open_id {
                match ws_state.items.iter().position(|i| i.id == id) {
                    Some(pos) => ws_state.detail_open = Some(pos),
                    None => ws_state.close_detail(),
                }
            }
        }
        Message::Mutated(res) => {
            // 失败时列表随后会按磁盘状态刷新回旧样子,用户会以为没生效——Toast 说明。
            if let Err(e) = &res {
                report_action_failed(ws_state, e);
            }
            request_todos_refresh(&ws_state.requests, project_id, service, handle, emit);
        }
        Message::CategoriesLoaded(categories) => {
            ws_state.categories = categories;
            ws_state.prune_category_filters();
        }
        Message::LoadFailed(kind, message) => {
            if kind == ServiceErrorKind::Unavailable {
                ws_state
                    .diagnostics
                    .push(format!("任务/分类读取失败(dozerd 不可用): {message}"));
            } else {
                ws_state.outbox.push_keyed_cooldown(
                    dozer_panel_host::NoticeLevel::Error,
                    dozer_model::LocalizedText::keyed(
                        TODO_OWNER,
                        "error.tasks_load_failed",
                        "Failed to load tasks: {message}",
                    )
                    .with_arg("message", message.clone()),
                    "todo-load",
                    std::time::Instant::now(),
                );
            }
        }
        Message::CategoryMutated(res) => {
            if let Err(e) = &res {
                ws_state.outbox.push(
                    dozer_panel_host::NoticeLevel::Error,
                    dozer_model::LocalizedText::keyed(
                        TODO_OWNER,
                        "error.category_failed",
                        "Category operation failed: {e}",
                    )
                    .with_arg("e", e.to_string()),
                );
            }
            let service1 = service.clone();
            let service2 = service.clone();
            let handle1 = handle.clone();
            let handle2 = handle.clone();
            let emit = std::sync::Arc::new(emit);
            let emit1 = emit.clone();
            let emit2 = emit;
            request_categories_refresh(
                &ws_state.requests,
                project_id,
                &service1,
                &handle1,
                move |m| emit1(m),
            );
            request_todos_refresh(
                &ws_state.requests,
                project_id,
                &service2,
                &handle2,
                move |m| emit2(m),
            );
        }
        Message::CategoryToggleExpand(id) => ws_state.toggle_category_expanded(id),
        Message::SelectView(view) => ws_state.view = view,
        Message::CategorySelect(filter) => select_category(ws_state, filter),
        Message::SourceSelect(filter) => ws_state.toggle_source_filter(filter),
        Message::StatusSelect(state) => ws_state.toggle_status_filter(state),
        Message::CategoryContextMenuOpen(_) => {}
        // 分类行被按下(武装拖拽)由内核拦截以取 `last_cursor`,不进这里。
        Message::CategoryRowPress(_) => {}
        Message::CategoryDragOver(target) => ws_state.set_category_drag_over(target),
        Message::CategoryDragRelease(cursor) => {
            let Some(drag) = ws_state.take_category_drag() else {
                return;
            };
            match release_action_at(&drag, &ws_state.categories, cursor) {
                ReleaseAction::Select(id) => {
                    select_category(ws_state, CategoryFilter::Node(id));
                }
                ReleaseAction::Reparent { id, new_parent } => {
                    ws_state.expand_for_reparent(new_parent);
                    let service = service.clone();
                    handle.spawn(async move {
                        let res = service
                            .reparent_category(id, new_parent)
                            .await
                            .map_err(|e| e.message);
                        emit(Message::CategoryMutated(res));
                    });
                }
                ReleaseAction::Nothing => {}
            }
        }
        Message::CategoryNewChild(parent_id) => {
            let service = service.clone();
            let project_id_owned = project_id;
            handle.spawn(async move {
                let res = service
                    .add_category(project_id_owned, Some(parent_id), "新分类".to_string())
                    .await;
                match res {
                    Ok(category) => {
                        emit(Message::CategoryRenameStart(category.id));
                        emit(Message::CategoryMutated(Ok(())));
                    }
                    Err(e) => emit(Message::CategoryMutated(Err(e.message))),
                }
            });
        }
        Message::CategoryNewSibling(parent_id) => {
            let service = service.clone();
            let project_id_owned = project_id;
            handle.spawn(async move {
                let res = service
                    .add_category(project_id_owned, parent_id, "新分类".to_string())
                    .await;
                match res {
                    Ok(category) => {
                        emit(Message::CategoryRenameStart(category.id));
                        emit(Message::CategoryMutated(Ok(())));
                    }
                    Err(e) => emit(Message::CategoryMutated(Err(e.message))),
                }
            });
        }
        Message::CategoryDelete(id) => {
            let service = service.clone();
            handle.spawn(async move {
                let res = service.delete_category(id).await.map_err(|e| e.message);
                emit(Message::CategoryMutated(res));
            });
        }
        Message::CategoryRenameStart(id) => {
            let Some(current) = ws_state.categories.iter().find(|c| c.id == id) else {
                return;
            };
            ws_state.category_renaming = Some((id, current.name.clone()));
            ws_state.category_rename_focus_pending = true;
        }
        Message::CategoryRenameEdit(text) => ws_state.set_category_rename_draft(text),
        Message::CategoryRenameSubmit => {
            if let Some((id, new_name)) = ws_state.commit_category_rename() {
                let service = service.clone();
                handle.spawn(async move {
                    let res = service
                        .rename_category(id, new_name)
                        .await
                        .map_err(|e| e.message);
                    emit(Message::CategoryMutated(res));
                });
            }
        }
        Message::CategoryMoveSibling(id, direction) => {
            let service = service.clone();
            handle.spawn(async move {
                let res = service
                    .move_category_sibling(id, direction)
                    .await
                    .map_err(|e| e.message);
                emit(Message::CategoryMutated(res));
            });
        }
        Message::DetailClose => ws_state.close_detail(),
        // 组内上下条导航:本地算邻居并切下标;有未提交内容时不动(按钮同时置灰)。
        // 回合/执行状态的回填由 `App::todo_detail_navigate` 拉。
        Message::DetailNavigate(delta) => {
            if ws_state.detail_has_draft() {
                return;
            }
            let Some(next_idx) = ws_state
                .detail_open_id()
                .and_then(|id| ws_state.detail_group_neighbor(id, delta))
                .and_then(|next| ws_state.items.iter().position(|t| t.id == next))
            else {
                return;
            };
            ws_state.detail_menu = None;
            ws_state.open_detail(next_idx, Vec::new());
        }
        Message::DetailDeleteRequest => {
            ws_state.detail_menu = None;
            ws_state.detail_delete_confirm = !ws_state.detail_is_executing();
        }
        Message::DetailDeleteCancel => ws_state.detail_delete_confirm = false,
        Message::DetailDeleteConfirm => {
            ws_state.detail_delete_confirm = false;
            if ws_state.detail_is_executing() {
                return;
            }
            let Some(item) = ws_state.detail_open.and_then(|idx| ws_state.items.get(idx)) else {
                return;
            };
            let id = item.id;
            let service = service.clone();
            handle.spawn(async move {
                let res = service.delete_todo(id).await.map_err(|e| e.message);
                emit(Message::Mutated(res));
            });
        }
        Message::DetailMenuClose => ws_state.detail_menu = None,
        // "返回任务":清掉文件预览,正文回到任务内容(滚动位置由网页恢复)。
        Message::DetailCloseFile => {
            ws_state.detail_file = None;
            ws_state.begin_detail_file();
        }
        Message::DetailFileLoaded(_, seq, view) => {
            if seq == ws_state.detail_file_seq && ws_state.detail_open.is_some() {
                ws_state.detail_file = Some(view);
            }
        }
        Message::DetailPathsChecked(_, todo_id, paths) => {
            if ws_state.detail_open_id() == Some(todo_id) {
                ws_state.detail_paths = paths;
            }
        }
        Message::DetailEditDirty(dirty) => ws_state.detail_edit_dirty = dirty,
        Message::DetailMenuToggle(menu) => {
            if ws_state.detail_menu == Some(menu) {
                ws_state.detail_menu = None;
            } else {
                if menu == DetailMenu::Calendar {
                    let (this_year, this_month, _) = today_ymd();
                    let planned = ws_state
                        .detail_open
                        .and_then(|i| ws_state.items.get(i))
                        .and_then(|item| item.plan_date.as_deref())
                        .and_then(parse_plan_date);
                    ws_state.detail_cal = match planned {
                        Some((y, m, _)) => (y, m),
                        None => (this_year, this_month),
                    };
                }
                ws_state.detail_menu = Some(menu);
            }
        }
        Message::DetailCalShift(delta) => {
            let (y, m) = ws_state.detail_cal;
            let index = y * 12 + (m as i32 - 1) + delta;
            ws_state.detail_cal = (index.div_euclid(12), index.rem_euclid(12) as u32 + 1);
        }
        // 已在上面被换成 StatusPick / SetCategory / CalendarPick。
        Message::DetailSetStatus(_) | Message::DetailSetCategory(_) | Message::DetailSetDate(_) => {
        }
        // 内核拦截(`App::todo_send_to_agent`),走到这里说明没人接,忽略。
        Message::DetailSendToAgent(_) => {}
        Message::DetailReplyInput(text) => ws_state.detail_reply_draft = text,
        Message::DetailReplySubmit => {
            // 乐观插入 + 置处理中标记在这里做(纯本地状态);真正发
            // `ProcessTodoNow` RPC 在 `App::todo_detail_process`(app.rs),
            // 那边会读 `detail_reply_draft` 拿文本、读 `items()[idx].id`
            // 拿任务 id。
            let draft = std::mem::take(&mut ws_state.detail_reply_draft);
            if !draft.trim().is_empty() {
                ws_state.push_optimistic_human_turn(draft);
            }
        }
        Message::StatusPick(idx, target) => {
            let Some(item) = ws_state.items.get(idx) else {
                return;
            };
            let stored_target = match target {
                TodoState::Pending => dozer_model::TodoStoredStatus::Todo,
                TodoState::Done => dozer_model::TodoStoredStatus::Done,
                TodoState::Suspended => dozer_model::TodoStoredStatus::Suspended,
                TodoState::InProgress => dozer_model::TodoStoredStatus::InProgress,
                TodoState::Review => dozer_model::TodoStoredStatus::Review,
                TodoState::Blocked => dozer_model::TodoStoredStatus::Blocked,
            };
            let service = service.clone();
            let id = item.id;
            handle.spawn(async move {
                let res = service
                    .set_todo_status(id, stored_target)
                    .await
                    .map_err(|e| e.message);
                emit(Message::Mutated(res));
            });
        }
        Message::CalendarPick(idx, day) => {
            if let Some(item) = ws_state.items.get(idx) {
                let id = item.id;
                let service = service.clone();
                handle.spawn(async move {
                    let res = service
                        .set_todo_plan_date(id, Some(day))
                        .await
                        .map_err(|e| e.message);
                    emit(Message::Mutated(res));
                });
            }
        }
        Message::Toggle(idx) => {
            let Some(item) = ws_state.items.get(idx) else {
                return;
            };
            let id = item.id;
            let target = !item.done;
            // 乐观更新:本地立即翻转,给出与迁移前同等的零延迟反馈。
            if let Some(item) = ws_state.items.get_mut(idx) {
                item.done = target;
                // 同步完成/取消完成的时间戳(`completed_at_for_toggle`:完成
                // → `Some(now)`,取消 → `None`),让 Done 徽章的 "MM-DD" 在
                // 服务端往返回来之前就能显示(与服务端 TodoStore 口径一致)。
                item.completed_at_ms =
                    completed_at_for_toggle(target, std::time::SystemTime::now()).map(|t| {
                        t.duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as u64
                    });
            }
            let service = service.clone();
            handle.spawn(async move {
                let res = service.toggle_todo(id, target).await.map_err(|e| e.message);
                emit(Message::Mutated(res));
            });
        }
        Message::AddTask(task) => {
            submit_new_todo(ws_state, task, project_id, service, handle, emit);
        }
        Message::AddFailed(task, error) => {
            let seq = ws_state.add_failed.as_ref().map_or(0, |(n, _)| *n) + 1;
            ws_state.add_failed = Some((seq, task));
            report_action_failed(ws_state, &error);
            request_todos_refresh(&ws_state.requests, project_id, service, handle, emit);
        }
        Message::EditText(id, text) => {
            let text = text.trim().to_string();
            let Some(item) = ws_state.items.iter().find(|i| i.id == id) else {
                return;
            };
            if text.is_empty() || item.text == text {
                return;
            }
            let service = service.clone();
            handle.spawn(async move {
                let res = service
                    .edit_todo_text(id, text)
                    .await
                    .map_err(|e| e.message);
                emit(Message::Mutated(res));
            });
        }
        Message::ReorderTo { id, after_id } => {
            let service = service.clone();
            handle.spawn(async move {
                let res = service
                    .reorder_todo(id, after_id)
                    .await
                    .map_err(|e| e.message);
                emit(Message::Mutated(res));
            });
        }
        Message::SetCategory(id, category_id) => {
            let service = service.clone();
            handle.spawn(async move {
                let res = service
                    .set_todo_category(id, category_id)
                    .await
                    .map_err(|e| e.message);
                // 与原分类选择器同一条刷新路径:分类与任务列表一并重拉。
                emit(Message::CategoryMutated(res));
            });
        }
        Message::AddHeight(px) => ws_state.set_add_input_height(px),
        Message::UiState { project_id, state } => {
            ws_state.ui_state.insert(project_id, state);
        }
        Message::ContentRetry => {}
    }
}
