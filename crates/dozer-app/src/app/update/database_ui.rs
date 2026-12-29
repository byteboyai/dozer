//! `Message::Database` 域的消息处理,从 `app/update.rs` 的 `update_inner` 拆出。
//!
//! 只搬运代码:`update_inner` 里原本连续的这一组分支按原顺序、原提前 `return`
//! 语义整体搬进来,外层只留一行路由。

use super::ssh_ui::TabAction;
use super::*;

/// 数据库页签栏事件 → 动作。`ids` 是当前各页签的 id(按显示顺序);页签已不存在时忽略,
/// 不误操作别的页签。空白占位页签的 × 只是选中它;数据库页签不支持拖拽换位。
pub(super) fn database_tab_action(
    event: byteui::interaction::tab_bar::TabBarEvent<database::DatabaseTabKey>,
    ids: &[usize],
) -> TabAction<database::Message> {
    use byteui::interaction::tab_bar::TabBarEvent;
    let index_of = |tab: usize| ids.iter().position(|id| *id == tab);
    match event {
        TabBarEvent::Select(key) => match key.tab {
            None => TabAction::Send(database::Message::SelectBlankTab),
            Some(tab) => index_of(tab).map_or(TabAction::Ignore, |idx| {
                TabAction::Send(database::Message::SelectTab(idx))
            }),
        },
        TabBarEvent::Close(key) => match key.tab {
            None => TabAction::Send(database::Message::SelectBlankTab),
            Some(tab) => index_of(tab).map_or(TabAction::Ignore, |idx| {
                TabAction::Send(database::Message::CloseTab(idx))
            }),
        },
        TabBarEvent::DragStart => TabAction::Dragging(true),
        TabBarEvent::DragEnd => TabAction::Dragging(false),
        TabBarEvent::Move { .. } | TabBarEvent::ContextMenu(_) => TabAction::Ignore,
    }
}

impl App {
    /// 当前项目某个数据库页签的导出内容,见 `database::export_payload`。
    pub(crate) fn database_export_payload(
        &self,
        tab_id: usize,
        format: database::ExportFormat,
    ) -> Option<(String, String)> {
        database::export_payload(&self.active_workspace()?.database, tab_id, format)
    }

    pub(super) fn update_database_ui(&mut self, msg: database::Message) {
        match msg {
            database::Message::TestConnectionResult(project_id, source_id, result) => {
                self.database_test_connection_result(project_id, source_id, result)
            }
            // schema 树两个异步结果同 `TestConnectionResult` 口径:自带 project_id,
            // 按自带 id 路由,不能用当前聚焦项目。特化分支必须排在通配
            // `Message::Database(msg)` 之前,否则永远匹配不到。
            database::Message::TablesLoaded(project_id, source_id, result) => {
                self.database_tables_loaded(project_id, source_id, result)
            }
            database::Message::ColumnsLoaded {
                project_id,
                source_id,
                schema,
                table,
                result,
            } => self.database_columns_loaded(project_id, source_id, schema, table, result),
            database::Message::BrowseResult(project_id, tab_id, run_seq, result) => {
                self.database_browse_result(project_id, tab_id, run_seq, result)
            }
            database::Message::QueryResult(project_id, tab_id, run_seq, result) => {
                self.database_query_result(project_id, tab_id, run_seq, result)
            }
            database::Message::CellContextMenu(tab_id, row, column) => {
                self.database_message(database::Message::CellSelected(tab_id, row, column));
                #[cfg(target_os = "macos")]
                {
                    let locale = self.locale.active_locale();
                    let items = self
                        .active_workspace()
                        .map(|ws| {
                            database::cell_menu_items(&ws.database, tab_id, row, column, locale)
                        })
                        .unwrap_or_default();
                    let at = self.files.last_right_click();
                    if let Some(msg) = self.menu_show(items, at) {
                        self.update(Message::Database(msg));
                    }
                }
            }
            database::Message::SourceContextMenu(source_id) => {
                self.database_source_context_menu(source_id);
            }
            // 页签栏(byteui `TabBar`)交互:按页签 id 现查下标,转成选中/关闭。
            database::Message::TabBar(event) => {
                let ids: Vec<usize> = self
                    .active_workspace()
                    .map(|ws| ws.database.content().tabs().iter().map(|t| t.id).collect())
                    .unwrap_or_default();
                match database_tab_action(event, &ids) {
                    TabAction::Send(msg) => self.update_database_ui(msg),
                    TabAction::Dragging(on) => self.tab_bar_dragging = on,
                    TabAction::Ignore => {}
                }
            }
            database::Message::TextInputMenuOpen(target) => {
                self.update(Message::TextInputMenuOpen(crate::app::TextInputTarget {
                    id: target.id,
                    secure: target.secure,
                }));
            }
            database::Message::ToggleListCollapse => {
                self.toggle_panel_list_collapse(PanelKind::Database);
            }
            database::Message::TabOverflowToggle => {
                #[cfg(target_os = "macos")]
                {
                    let last_cursor = self.last_cursor;
                    let items = self
                        .active_workspace()
                        .map(|ws| {
                            database::tab_overflow_items(&ws.database, self.locale.active_locale())
                        })
                        .unwrap_or_default();
                    if let Some(msg) = self.menu_show(items, last_cursor) {
                        self.update(Message::Database(msg));
                    }
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let last_cursor = self.last_cursor;
                    self.with_focused_project(|ws, _io| {
                        ws.database.content_mut().toggle_tab_overflow(last_cursor);
                    });
                }
            }
            database::Message::TabOverflowDismiss => {
                self.with_focused_project(|ws, _io| {
                    ws.database.content_mut().dismiss_tab_overflow();
                });
            }
            database::Message::Hover(id, h) => self.set_hover(id, h),
            msg => self.database_message(msg),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use byteui::interaction::tab_bar::TabBarEvent;

    fn key(tab: Option<usize>) -> database::DatabaseTabKey {
        database::DatabaseTabKey { scope: 3, tab }
    }

    #[test]
    fn database_tab_events_resolve_by_id_not_position() {
        // 页签 id 10、20、30:关掉 20 之后再来的事件按 id 找,不会落到别的页签上。
        let ids = [10, 30];
        assert!(matches!(
            database_tab_action(TabBarEvent::Select(key(Some(30))), &ids),
            TabAction::Send(database::Message::SelectTab(1))
        ));
        assert!(matches!(
            database_tab_action(TabBarEvent::Close(key(Some(10))), &ids),
            TabAction::Send(database::Message::CloseTab(0))
        ));
        assert!(matches!(
            database_tab_action(TabBarEvent::Select(key(Some(20))), &ids),
            TabAction::Ignore
        ));
        assert!(matches!(
            database_tab_action(TabBarEvent::Close(key(None)), &ids),
            TabAction::Send(database::Message::SelectBlankTab)
        ));
    }

    #[test]
    fn database_tab_drag_never_reorders() {
        assert!(matches!(
            database_tab_action(TabBarEvent::DragStart, &[]),
            TabAction::Dragging(true)
        ));
        assert!(matches!(
            database_tab_action(
                TabBarEvent::Move {
                    id: key(Some(1)),
                    to: 0
                },
                &[1]
            ),
            TabAction::Ignore
        ));
    }
}
