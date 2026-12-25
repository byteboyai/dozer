//! `Message::Todo` 的库消息分支,从 `app/update.rs` 的 `update_inner` 拆出。
//!
//! 只搬运代码:分支按原顺序、原提前 `return` 语义整体搬入,外层只留一行路由。

use super::*;

impl App {
    pub(super) fn update_todo_ui(&mut self, msg: todo::Message) {
        match msg {
            todo::Message::Hover(slot, h) => self.set_hover(todo::hover_id_of(slot), h),
            todo::Message::TextInputMenuOpen(target) => {
                self.update(Message::TextInputMenuOpen(todo::text_target_of(target)));
            }
            todo::Message::ToggleListCollapse => {
                self.toggle_panel_list_collapse(PanelKind::Todo);
            }
            todo::Message::ContentRetry => self.todo_webview.clear_failed(),
            todo::Message::CategoryContextMenuOpen(id) => {
                self.todo_category_context_menu(id);
            }
            todo::Message::DetailMenuToggle(todo::DetailMenu::Status) => {
                self.todo_detail_status_menu();
            }
            todo::Message::DetailMenuToggle(todo::DetailMenu::Category) => {
                self.todo_detail_category_menu();
            }
            todo::Message::DetailSetStatus(state) => {
                // 详情弹窗改状态后跳到组内下一条(与「下一条」同序、不循环);
                // 选的状态没变、有未保存草稿或已是最后一条时不跳。
                let advance = self.active_workspace().is_some_and(|ws| {
                    ws.todo
                        .detail_open_idx()
                        .and_then(|idx| ws.todo.items().get(idx))
                        .is_some_and(|item| {
                            let alive = item.dispatch_session_id.as_deref().is_some_and(|sid| {
                                ws.tabs
                                    .iter()
                                    .chain(ws.ssh_tabs.iter())
                                    .any(|t| t.alive && t.info.id == sid)
                            });
                            let current =
                                todo::status_choice_state(todo::todo_display_state(item, alive));
                            state != current
                                && !ws.todo.detail_has_draft()
                                && ws.todo.detail_group_neighbor(item.id, 1).is_some()
                        })
                });
                self.todo_message(todo::Message::DetailSetStatus(state));
                if advance {
                    self.todo_detail_navigate(1);
                }
            }
            // 日历由任务详情弹窗宿主(独立窗口)用原生 NSDatePicker 弹出,
            // 不到这里;真走到了就忽略。
            todo::Message::DetailMenuToggle(todo::DetailMenu::Calendar) => {}
            // 分类行被按下:内核拦截以取 `last_cursor`(同文件树
            // `TreeRowPress` 的做法),武装 `Pending`。之后是否确认、松手
            // 收尾、Esc 取消都交给窗口事件与 `todo::update`。
            todo::Message::CategoryRowPress(id) => {
                let press_pos = self.last_cursor;
                self.with_focused_project(|ws, _io| {
                    ws.todo
                        .arm_category_drag(id, press_pos, std::time::Instant::now());
                });
            }
            // 以下几种分类动作都是从右键菜单里点出来的:先关掉菜单本
            // 身,镜像 `files.rs::RenameStart` 落盘动作时
            // `app_state.context_menu = None;` 的既有口径。
            todo::Message::CategoryNewChild(_)
            | todo::Message::CategoryNewSibling(_)
            | todo::Message::CategoryDelete(_)
            | todo::Message::CategoryRenameStart(_)
            | todo::Message::CategoryMoveSibling(_, _) => {
                self.category_context_menu = None;
                self.todo_message(msg);
            }
            other => self.todo_message(other),
        }
    }

    /// 任务详情弹窗状态下拉:macOS 原生菜单(当前项带 ✓,颜色区分)。
    /// 弹窗内容保持不动(不再靠缩小 webview 让位)。
    fn todo_detail_status_menu(&mut self) {
        use crate::chrome::native_menu::Item;
        let locale = self.locale.active_locale();
        let colors = byteui::theme::color::current();
        let items: Vec<Item<Message>> = {
            let Some(ws) = self.active_workspace() else {
                return;
            };
            let Some(idx) = ws.todo.detail_open_idx() else {
                return;
            };
            let Some(item) = ws.todo.items().get(idx) else {
                return;
            };
            let alive = item.dispatch_session_id.as_deref().is_some_and(|sid| {
                ws.tabs
                    .iter()
                    .chain(ws.ssh_tabs.iter())
                    .any(|t| t.alive && t.info.id == sid)
            });
            // 状态选择里不提供「受阻」;受阻任务按下拉里的「进行中」算。
            let current = todo::status_choice_state(todo::todo_display_state(item, alive));
            let mut items: Vec<Item<Message>> = [
                (todo::TodoState::Pending, "status.pending", "To do"),
                (todo::TodoState::Suspended, "status.suspended", "Suggested"),
                (
                    todo::TodoState::InProgress,
                    "status.in_progress",
                    "In progress",
                ),
                (todo::TodoState::Review, "status.review", "In review"),
                (todo::TodoState::Done, "status.done", "Done"),
            ]
            .into_iter()
            .map(|(state, key, fallback)| {
                let selected = state == current;
                let label = dozer_panel_todo::i18n::t(key, fallback, locale);
                Item::Entry {
                    icon: None,
                    icon_color: None,
                    label: if selected {
                        format!("✓ {label}")
                    } else {
                        label
                    },
                    color: if selected { colors.gold } else { colors.body },
                    enabled: true,
                    msg: Message::Todo(todo::Message::DetailSetStatus(state)),
                }
            })
            .collect();
            items.push(Item::Separator);
            items.push(Item::Entry {
                icon: Some(icons::IconKind::Send),
                icon_color: Some(colors.cream),
                label: dozer_panel_todo::i18n::t("card.send_to_agent", "Send to Agent", locale),
                color: colors.body,
                enabled: true,
                msg: Message::Todo(todo::Message::DetailSendToAgent(item.id)),
            });
            let executing = ws.todo.detail_is_executing();
            items.push(Item::Entry {
                icon: Some(icons::IconKind::Trash),
                icon_color: Some(colors.red),
                label: if executing {
                    dozer_panel_todo::i18n::t(
                        "detail_delete.running",
                        "The task is running and cannot be deleted",
                        locale,
                    )
                } else {
                    dozer_panel_todo::i18n::t("detail_delete.button", "Delete task", locale)
                },
                color: colors.red,
                enabled: !executing,
                msg: Message::Todo(todo::Message::DetailDeleteRequest),
            });
            items
        };
        let pos = self.last_cursor;
        if let Some(msg) = self.menu_show(items, pos) {
            self.update(msg);
        }
    }

    /// 任务详情弹窗分类下拉:macOS 原生菜单(树形缩进,当前项带 ✓)。
    fn todo_detail_category_menu(&mut self) {
        use crate::chrome::native_menu::Item;
        let locale = self.locale.active_locale();
        let colors = byteui::theme::color::current();
        let mut items: Vec<Item<Message>> = Vec::new();
        {
            let Some(ws) = self.active_workspace() else {
                return;
            };
            let Some(idx) = ws.todo.detail_open_idx() else {
                return;
            };
            let Some(item) = ws.todo.items().get(idx) else {
                return;
            };
            let current = item.category_id;
            let entry = |label: String, selected: bool, category_id: Option<i64>| Item::Entry {
                icon: None,
                icon_color: None,
                label: if selected {
                    format!("✓ {label}")
                } else {
                    label
                },
                color: if selected { colors.gold } else { colors.body },
                enabled: true,
                msg: Message::Todo(todo::Message::DetailSetCategory(category_id)),
            };
            items.push(entry(
                dozer_panel_todo::i18n::t("category.uncategorized", "Uncategorized", locale),
                current.is_none(),
                None,
            ));
            for (depth, category) in todo::category_rows(ws.todo.categories()) {
                items.push(entry(
                    format!("{}{}", "    ".repeat(depth), category.name),
                    current == Some(category.id),
                    Some(category.id),
                ));
            }
        }
        let pos = self.last_cursor;
        if let Some(msg) = self.menu_show(items, pos) {
            self.update(msg);
        }
    }
}
