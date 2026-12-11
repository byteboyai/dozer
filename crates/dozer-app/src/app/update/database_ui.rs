//! `Message::Database` 域的消息处理,从 `app/update.rs` 的 `update_inner` 拆出。
//!
//! 只搬运代码:`update_inner` 里原本连续的这一组分支按原顺序、原提前 `return`
//! 语义整体搬进来,外层只留一行路由。

use super::*;

impl App {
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
            database::Message::SourceContextMenu(source_id) => {
                self.database_source_context_menu(source_id);
            }
            database::Message::TabHover(target, idx, hovered) => {
                // 内容窗格 tab 本体/关闭按钮的悬停,转发成 `HoverId`(同
                // `ToolbarHover` 的口径)。
                let id = match target {
                    database::DatabaseTabHoverTarget::Title => {
                        HoverId::tab_item(PanelKind::Database, idx as u64)
                    }
                    database::DatabaseTabHoverTarget::Close => {
                        HoverId::tab_close(PanelKind::Database, idx as u64)
                    }
                };
                self.set_hover(id, hovered);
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
