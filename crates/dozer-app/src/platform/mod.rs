//! 窗口/拖拽/文件选择平台胶水。Phase 1 结构重组时从 `main.rs` 抽出:原
//! 生交通灯居中、顶栏原生拖窗守卫、外部文件拖拽悬停位置追踪、文件/目录
//! 选择。全部逻辑保持原样,只改模块归属。

pub mod approval_overlay;
pub mod confirm_overlay;
pub(crate) mod cursor;
pub mod database_drivers_overlay;
pub mod database_source_overlay;
pub(crate) mod diff_webview;
pub mod edit_history_overlay;
pub mod file_drag;
pub mod file_history_overlay;
pub mod files_move_overlay;
pub mod group_create_overlay;
pub mod locale;
pub mod native_date_picker;
pub mod notification_overlay;
pub mod overlay_gpu;
pub(crate) mod overlay_host;
pub mod overlay_window;
pub mod picker;
pub mod project_create_overlay;
pub mod project_delete_overlay;
pub mod project_scaffold_overlay;
pub(crate) mod redraw_schedule;
pub mod search_overlay;
pub mod settings_overlay;
pub mod ssh_host_overlay;
pub mod sync_timing;
pub mod toast_overlay;
pub mod todo_detail_overlay;
pub mod window;
pub mod window_events;
pub mod zoom_shortcut;
