// crates/dozer-app/src/webview_geometry.rs
//! Files/Project/Web 三个挂了原生 wry webview 的面板共用的几何计算:
//! webview 矩形(`content_pane_bounds_for`)、文件树列表列矩形
//! (`left_list_pane_bounds_for`)、点击命中判断(`is_in_content_column`)。
//! 命名按宿主通用口径(内容列/列表列),不含"文件预览"业务词——真正的文件预览/编辑器
//! 业务(`preview_open_path` 等)留在 `app.rs`,同 `rail.rs` 里
//! `panel_select`/`terminal.rs` 里 `term_input` 留在内核的理由一致(C7)。
//!
//! 依赖的配对列宽公式(`pair_content_width`/`pair_x0_and_width`/
//! `pair_columns`/`PairColumns`/`maximized_box_x_range`/
//! `maximized_box_height`)服务范围远超这三个函数,留在 `app.rs`,只放宽
//! 了可见性。见
//! `docs/superpowers/specs/2026-08-21-webview-geometry-extraction-design.md`。

use crate::app::{
    MaximizedPane, PanelKind, ShellState, Side, left_zone_width, maximized_box_height,
    maximized_box_x_range, pair_columns, pair_content_width, pair_x0_and_width, right_zone_width,
};
use crate::theme;

/// 窗口逻辑尺寸 → `side` 这一侧当前活跃 webview 面板(如果有)的内容区
/// 矩形(逻辑像素 x/y/w/h),供 main.rs 摆放 wry webview 用。`side` 这一
/// 侧收起、或不是 webview 面板(GitLog/Todo/Database/Ssh/Agent/
/// Conversations/Usage)时返回零尺寸矩形。
///
/// 放大态:另一侧被放大时这一侧内容被 `maximize_overlay` 的变暗遮罩整片
/// 盖住——但 wry webview 是原生子视图,不听 iced 的绘制顺序摆布,会无视
/// 遮罩径直叠在最上面,必须用零尺寸矩形把它真正藏起来(与 `collapsed`
/// 分支同一手法)。这一侧被放大时,矩形要按 `maximize_overlay` 实际渲染
/// 的更大盒子重新换算,不能再用平时的 zone 宽度公式。
///
/// 2026-08-19 Stage 4a 审阅后修订:此前隐式假设"任一时刻至多一个 webview
/// 面板活跃、只服务左栏",在 `Files` 留左栏、`Project` 挪右栏这类一步
/// 拖拽即可达到的状态下会漏掉右栏那一个——现在两侧各自独立算,`main.rs`
/// 对左右两侧各调一次。
pub fn content_pane_bounds_for(
    side: Side,
    window_width: f32,
    window_height: f32,
    state: &ShellState,
) -> (f32, f32, f32, f32) {
    let collapsed = match side {
        Side::Left => state.left_collapsed,
        Side::Right => state.right_collapsed,
    };
    if collapsed {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let kind = match side {
        Side::Left => state.left_view,
        Side::Right => state.right_view,
    };
    let mirrored = state.layout.rail_layout.side_of(kind) != kind.default_side();
    if let Some(maximized) = state.maximized {
        let (x0, avail_w) = maximized_box_x_range(window_width);
        let y0 = byteui::theme::geometry::top_bar_height()
            + byteui::theme::geometry::maximize_overlay_padding();
        // 放大的是另一侧:这一侧内容被变暗遮罩整片盖住,原生 wry 子视图
        // 不听 iced 绘制顺序,必须用零尺寸矩形真正藏起来(同 `collapsed`
        // 分支同一手法)。
        let showing_side = match maximized {
            MaximizedPane::Left => Side::Left,
            MaximizedPane::Right => Side::Right,
        };
        if side != showing_side {
            return (0.0, 0.0, 0.0, 0.0);
        }
        // 两分支 chrome 高度不同(浏览器仍有地址栏,文件预览已去掉),必须
        // 各用各的常量——共用一个会在文件预览顶上留出一截再也画不出东西
        // 的空白(webview 摆位比实际渲染的 tab 栏低了一整个地址栏的高度)。
        let avail_h = (maximized_box_height(window_height)
            - byteui::theme::geometry::status_bar_height())
        .max(0.0);
        return match kind {
            PanelKind::Files => {
                let y = y0 + byteui::theme::geometry::preview_chrome_top_px();
                let h = (avail_h - byteui::theme::geometry::preview_chrome_top_px() - 8.0).max(0.0);
                if state.dims.files_tree_collapsed {
                    // 同非放大态分支:收起文件树后内容拿满放大盒子整宽(无列表/分隔线)。
                    let x = x0 + 8.0;
                    let w = (avail_w - 16.0).max(0.0);
                    (x, y, w, h)
                } else {
                    let pair_w = pair_content_width(avail_w);
                    let cols = pair_columns(pair_w, state.dims.files_split, mirrored);
                    let x = x0 + cols.content_x + 8.0;
                    let w = (cols.content_w - 16.0).max(0.0);
                    (x, y, w, h)
                }
            }
            // 浏览器(Web)是单栏(无配对),放大态占满整条放大盒子,side
            // 不影响它的矩形——但仍需先过上面的 `side != showing_side` 判断。
            PanelKind::Web => {
                let find = state.browser_find_extra_px;
                let y = y0 + byteui::theme::geometry::browser_chrome_top_px() + find;
                let h = (avail_h
                    - byteui::theme::geometry::browser_chrome_top_px()
                    - find
                    - 8.0)
                    .max(0.0);
                if state.browser_bookmarks_open {
                    let pair_w = pair_content_width(avail_w);
                    let bookmarks = bookmarks_width(pair_w, state.dims.browser_bookmarks_width);
                    let w = (pair_w - bookmarks - 16.0).max(0.0);
                    (x0 + 8.0, y, w, h)
                } else {
                    (x0 + 8.0, y, (avail_w - 16.0).max(0.0), h)
                }
            }
            // 应用面板(bytehost A4b1):单栏、无 chrome,放大态占满整条放大盒子。
            PanelKind::App(_) => {
                let h = (avail_h - 8.0).max(0.0);
                let x = x0 + 8.0;
                let w = (avail_w - 16.0).max(0.0);
                (x, y0, w, h)
            }
            // Git 提交图是原生 Canvas 绘制,不挂 webview 子视图。
            PanelKind::GitLog
            // Todo 面板同 GitLog,纯 iced 绘制,不挂 webview 子视图。
            | PanelKind::Todo => (0.0, 0.0, 0.0, 0.0),            PanelKind::Project => {
                let y = y0 + byteui::theme::geometry::preview_chrome_top_px();
                let h = (avail_h - byteui::theme::geometry::preview_chrome_top_px() - 8.0).max(0.0);
                if state.dims.project_list_collapsed {
                    // 同 Files 的 `files_tree_collapsed` 分支:列表列收起后
                    // `panel_body` 用 `Length::Fill` 渲染预览,拿满放大盒子整宽。
                    let x = x0 + 8.0;
                    let w = (avail_w - 16.0).max(0.0);
                    (x, y, w, h)
                } else {
                    let pair_w = pair_content_width(avail_w);
                    let cols = pair_columns(pair_w, state.dims.project_split, mirrored);
                    let x = x0 + cols.content_x + 8.0;
                    let w = (cols.content_w - 16.0).max(0.0);
                    (x, y, w, h)
                }
            }
            // Database/Ssh/Todo/GitLog 纯 iced 绘制,不挂 webview 子视图;
            // Agent/Usage 同理——任一侧放大只要显示的是这几种,
            // 都没有 webview 可摆。
            PanelKind::Database
            | PanelKind::Ssh
            | PanelKind::Agent
            | PanelKind::GroupChat
            | PanelKind::Usage
            | PanelKind::CodeHealth => (0.0, 0.0, 0.0, 0.0),
            // 审阅内容放大态:跟非放大态同一份 `!mirrored` 理由,只是
            // x0/avail_w/avail_h 换成放大盒子的换算(同 Files/Project 放大
            // 态分支)。
            PanelKind::Conversations => {
                let y = y0 + byteui::theme::geometry::preview_chrome_top_px();
                let h = (avail_h - byteui::theme::geometry::preview_chrome_top_px() - 8.0).max(0.0);
                let pair_w = pair_content_width(avail_w);
                let cols = pair_columns(pair_w, state.dims.conversations_split, !mirrored);
                let x = x0 + cols.content_x + 8.0;
                let w = (cols.content_w - 16.0).max(0.0);
                (x, y, w, h)
            }
        };
    }
    let (zone_x0, zone_w) = pair_x0_and_width(side, window_width, state);
    // `left_zone`/`right_zone` 的上下 margin:webview 必须跟着 inset,否则
    // 会戳出外边框(原生子视图不听 iced 布局,逐像素靠这里算)。左右 margin
    // 同样要算进去,否则去掉外边框后 webview 会戳出新增的留白。
    let m = match side {
        Side::Left => theme::region::left_zone().margin,
        Side::Right => theme::region::right_zone().margin,
    };
    let y_top =
        |chrome_top: f32| -> f32 { byteui::theme::geometry::top_bar_height() + m.top + chrome_top };
    // 底部扣 footbar(`extensions::footbar::view` 的固定高度
    // = `byteui::theme::geometry::footbar_height()`)——wry webview 不听 iced
    // 布局,若不扣会把 footbar 文字盖在底下。不留额外 8px 间隙,让
    // webview 底部紧贴 footbar 顶部(只留 zone 的下 margin)。
    let h_for = |y: f32| -> f32 {
        (window_height - y - m.bottom - byteui::theme::geometry::footbar_height()).max(0.0)
    };
    match kind {
        PanelKind::Files => {
            let y = y_top(byteui::theme::geometry::preview_chrome_top_px());
            let h = h_for(y);
            if state.dims.files_tree_collapsed {
                // 收起文件树:配对只剩内容列(见 `app.rs::panel_body` 的
                // `files_tree_collapsed` 分支——树列表与分隔线都不渲染,预览
                // 拿满整条配对宽)。webview 必须跟着拿满,否则宽度冻结在
                // `files_split` 给树留出比例宽的量,不随收起自动扩展。注意
                // 不能用 `zone_w`(那是 `pair_content_width`,已扣过分隔线)——用
                // 原始区宽(无配对、无分隔线的场合,同 Web 单栏)才对齐 iced 的
                // `Length::Fill` 实际渲染宽度。
                let zone_raw_w = match side {
                    Side::Left => left_zone_width(window_width, state),
                    Side::Right => right_zone_width(window_width, state),
                };
                let x = zone_x0 + 8.0 + m.left;
                let w = (zone_raw_w - 16.0 - m.left - m.right).max(0.0);
                (x, y, w, h)
            } else {
                let cols = pair_columns(zone_w, state.dims.files_split, mirrored);
                let x = zone_x0 + cols.content_x + 8.0 + m.left;
                let w = (cols.content_w - 16.0 - m.left - m.right).max(0.0);
                (x, y, w, h)
            }
        }
        // 浏览器(Web):收藏夹侧栏关闭时单栏占满该侧面板区;打开时网页内容
        // 让出收藏夹侧栏的宽度。收藏夹在"内容"前面还是后面同样按
        // `mirrored` 决定(`split` 参数传 "收藏夹占比" = `1.0 -
        // browser_bookmarks_split`,因为该字段存的是内容占比,和其余 split
        // 字段"存列表侧占比"的语义相反)。
        // Web 单栏没有配对,占用**整条**左/右面板区宽——不是 `pair_x0_and_width`
        // 返回的 `zone_w`(扣过中间分隔线的配对宽),要用原始区宽。
        PanelKind::Web => {
            let y = y_top(
                byteui::theme::geometry::browser_chrome_top_px() + state.browser_find_extra_px,
            );
            let h = h_for(y);
            let zone_raw_w = match side {
                Side::Left => left_zone_width(window_width, state),
                Side::Right => right_zone_width(window_width, state),
            };
            let (x, w) = if state.browser_bookmarks_open {
                // 与 `browser::view` 一致:网页在前、收藏夹固定宽在后,放哪一栏都一样。
                // 两栏总宽要扣掉中间分隔线,否则 webview 右边界会戳出内容列。
                let pair_w = pair_content_width(zone_raw_w);
                let bookmarks = bookmarks_width(pair_w, state.dims.browser_bookmarks_width);
                let x = zone_x0 + 8.0 + m.left;
                let w = (pair_w - bookmarks - 16.0 - m.left - m.right).max(0.0);
                (x, w)
            } else {
                let x = zone_x0 + 8.0 + m.left;
                let w = (zone_raw_w - 16.0 - m.left - m.right).max(0.0);
                (x, w)
            };
            (x, y, w, h)
        }
        PanelKind::GitLog => (0.0, 0.0, 0.0, 0.0),
        // Todo 面板同 GitLog,纯 iced 绘制,不挂 webview 子视图。
        PanelKind::Todo => (0.0, 0.0, 0.0, 0.0),
        // Project 面板右配对(项目预览)是 Files 同款预览 chrome,按
        // `project_split` 算出右配对那条 webview 矩形。
        PanelKind::Project => {
            let y = y_top(byteui::theme::geometry::preview_chrome_top_px());
            let h = h_for(y);
            if state.dims.project_list_collapsed {
                // 同 Files 的 `files_tree_collapsed` 分支:列表列收起后
                // `panel_body` 用 `Length::Fill` 渲染预览,webview 必须跟着拿满
                // 原始区宽,不能再按 `project_split` 给列表留比例宽。
                let zone_raw_w = match side {
                    Side::Left => left_zone_width(window_width, state),
                    Side::Right => right_zone_width(window_width, state),
                };
                let x = zone_x0 + 8.0 + m.left;
                let w = (zone_raw_w - 16.0 - m.left - m.right).max(0.0);
                (x, y, w, h)
            } else {
                let cols = pair_columns(zone_w, state.dims.project_split, mirrored);
                let x = zone_x0 + cols.content_x + 8.0 + m.left;
                let w = (cols.content_w - 16.0 - m.left - m.right).max(0.0);
                (x, y, w, h)
            }
        }
        // Database 面板同 Project,纯 iced 绘制,不挂 webview 子视图。
        PanelKind::Database => (0.0, 0.0, 0.0, 0.0),
        // SSH 面板同 Project,纯 iced 绘制,阶段 1 不挂 webview 子视图。
        PanelKind::Ssh => (0.0, 0.0, 0.0, 0.0),
        // Stage 4a 跨栏拖拽:该侧视图可为另一栏面板,纯 iced 绘制、该侧
        // 无 webview 可摆,装空矩形。
        PanelKind::Agent | PanelKind::GroupChat | PanelKind::Usage | PanelKind::CodeHealth => {
            (0.0, 0.0, 0.0, 0.0)
        }
        // 应用面板(bytehost A4b1):单栏、无配对,占满整条面板区(同 `Web` 关掉收藏夹时的算法,
        // 只是没有地址栏 chrome)。
        PanelKind::App(_) => {
            let y = y_top(0.0);
            let h = h_for(y);
            let zone_raw_w = match side {
                Side::Left => left_zone_width(window_width, state),
                Side::Right => right_zone_width(window_width, state),
            };
            let x = zone_x0 + 8.0 + m.left;
            let w = (zone_raw_w - 16.0 - m.left - m.right).max(0.0);
            (x, y, w, h)
        }
        // 审阅内容(2026-08-21 webview trace 改造):跟 Files/Project 同款
        // "配对列宽 + preview chrome 高度"算法,但 `mirrored` 要取反——
        // app.rs 的 `PanelKind::Conversations` 分支未镜像时渲染顺序是
        // `[review, divider, list]`(内容先),跟 `pair_columns` 的内建
        // 默认("mirrored=false → list 先")相反,同 Web 收藏夹那处的手法。
        PanelKind::Conversations => {
            let y = y_top(byteui::theme::geometry::preview_chrome_top_px());
            let h = h_for(y);
            let cols = pair_columns(zone_w, state.dims.conversations_split, !mirrored);
            let x = zone_x0 + cols.content_x + 8.0 + m.left;
            let w = (cols.content_w - 16.0 - m.left - m.right).max(0.0);
            (x, y, w, h)
        }
    }
}

/// `side` 这一侧文件树的**目录列表 Scrollable** 在窗口坐标系里的矩形
/// (上/左/宽/高,逻辑像素),供 main.rs 做外部文件拖拽命中测试。返回的
/// 矩形只覆盖列表视口本身——命中测试据此把窗口 Y 换算成 `tree_scroll`
/// 偏移下的"可见行序号",再推出那行是不是目录。
///
/// 与 `content_pane_bounds_for` 同源(外层)但其目标是**配对里 list 那一
/// 栏**(树),不是 webview 的 content 列,所以横向起点用 `pair_columns`
/// 的 `list_x`(mirrored 时在 content 之后)、纵向起点换用
/// `tree_chrome_top_px`(面板头+搜索/工具栏),底部扣 `git 脚注栏` 而非
/// footbar 专用常量。
///
/// 不可命中(该侧收起 / 不是 Files / 放大的是另一侧)时返回零尺寸矩形。
/// 该侧被放大(`MaximizedPane` 对应该侧)按 `maximize_overlay` 的实际盒子
/// 换算。
pub fn left_list_pane_bounds_for(
    side: Side,
    window_width: f32,
    window_height: f32,
    state: &ShellState,
) -> (f32, f32, f32, f32) {
    let zero = || (0.0, 0.0, 0.0, 0.0);
    let kind = match side {
        Side::Left => state.left_view,
        Side::Right => state.right_view,
    };
    let collapsed = match side {
        Side::Left => state.left_collapsed,
        Side::Right => state.right_collapsed,
    };
    // 文件树列表子栏被收起(`files_tree_collapsed`)时不再渲染,没有可拖放命中
    // 的目标,同样返回零尺寸。
    if collapsed || kind != PanelKind::Files || state.dims.files_tree_collapsed {
        return zero();
    }
    let m = match side {
        Side::Left => theme::region::left_zone().margin,
        Side::Right => theme::region::right_zone().margin,
    };
    let p = theme::region::project_pane();
    let mirrored =
        state.layout.rail_layout.side_of(PanelKind::Files) != PanelKind::Files.default_side();
    if let Some(maximized) = state.maximized {
        let showing_side = match maximized {
            MaximizedPane::Left => Side::Left,
            MaximizedPane::Right => Side::Right,
        };
        if side != showing_side {
            return zero();
        }
        let (x0, avail_w) = maximized_box_x_range(window_width);
        let y_top = byteui::theme::geometry::top_bar_height()
            + byteui::theme::geometry::maximize_overlay_padding();
        let avail_h = (maximized_box_height(window_height)
            - byteui::theme::geometry::status_bar_height())
        .max(0.0);
        let pair_w = pair_content_width(avail_w);
        let cols = pair_columns(pair_w, state.dims.files_split, mirrored);
        let x = if mirrored {
            x0 + cols.list_x + byteui::theme::geometry::divider_width() + m.left + p.padding.left
        } else {
            x0 + cols.list_x + m.left + p.padding.left
        };
        let w = (cols.list_w - p.padding.left - p.padding.right).max(0.0);
        let y = y_top + m.top + p.padding.top + theme::geometry::tree_chrome_top_px();
        let h = (avail_h
            - m.top
            - m.bottom
            - p.padding.top
            - p.padding.bottom
            - theme::geometry::tree_chrome_top_px()
            - theme::geometry::tree_chrome_bottom_px())
        .max(0.0);
        return (x, y, w, h);
    }
    // `pair_x0_and_width` 返回的第二个值已经是 `pair_content_width(...)`
    // 之后的值(扣过分隔线的配对内容宽)——直接用作 `pair_columns` 的
    // `pair_w`,不要再包一层 `pair_content_width`,否则宽度多扣一次分隔线。
    let (zone_x0, zone_w) = pair_x0_and_width(side, window_width, state);
    let cols = pair_columns(zone_w, state.dims.files_split, mirrored);
    let x = if mirrored {
        zone_x0 + cols.list_x + byteui::theme::geometry::divider_width() + m.left + p.padding.left
    } else {
        zone_x0 + cols.list_x + m.left + p.padding.left
    };
    let w = (cols.list_w - p.padding.left - p.padding.right).max(0.0);
    let y_pane = byteui::theme::geometry::top_bar_height() + m.top;
    let y = y_pane + p.padding.top + theme::geometry::tree_chrome_top_px();
    let h = ((window_height - m.bottom - byteui::theme::geometry::footbar_height())
        - (y_pane + p.padding.top + theme::geometry::tree_chrome_top_px())
        - p.padding.bottom
        - theme::geometry::tree_chrome_bottom_px())
    .max(0.0);
    (x, y, w, h)
}

/// Git Log 面板右下 diff pane 在窗口坐标系里的矩形(上/左/宽/高,逻辑
/// 像素),供 main.rs 摆放 diff 的 CodeMirror 原生 wry webview 用。
///
/// 与 `content_pane_bounds_for` 同谱系(zone/镜像/放大态处理一致),但
/// 这个 pane 不是"配对里的 content 列"那么简单——它嵌在 Git Log 自己
/// 两层配对里。第一层:面板 body 是 `row![左(提交列表) | 分隔线 | 右(文件
/// 列表+diff)]`,按 `git_log_split` 分左右,`mirrored` 时交换渲染顺序。
/// 第二层:右侧那一列再按 `git_log_file_diff_split` 上下分,固定头部
/// (`git_log_diff_header_h_px`)与横向分割线(`divider_width`)不参与权重
/// 分配,余下高度按 top:bottom portion 分。所以横向起点/宽度用
/// `git_log_split`(内容列),纵向起点/高度用 `git_log_file_diff_split` 的下
/// portion,二者不可混用。
///
/// 返回的矩形是交给原生 wry 子视图的**精确**落点,必须落在面板实际渲染的
/// diff 盒子之内:横向要扣掉 zone 内边距(1)与内容列自己的 `project_pane`
/// 左右内边距(各 8),纵向底要扣掉 zone 内边距;放大态则直接落在金色描边
/// 盒之内。少扣任何一项,直角原生子视图(恒盖在 iced 之上)就会越界戳出
/// 面板外框。
///
/// 不可摆放(该侧收起 / 不是 GitLog / 放大的是另一侧)时返回零尺寸矩形。
pub fn git_log_diff_pane_bounds_for(
    side: Side,
    window_width: f32,
    window_height: f32,
    state: &ShellState,
) -> (f32, f32, f32, f32) {
    let zero = || (0.0, 0.0, 0.0, 0.0);
    let kind = match side {
        Side::Left => state.left_view,
        Side::Right => state.right_view,
    };
    let collapsed = match side {
        Side::Left => state.left_collapsed,
        Side::Right => state.right_collapsed,
    };
    if collapsed || kind != PanelKind::GitLog {
        return zero();
    }
    let p = theme::region::project_pane();
    let divider = byteui::theme::geometry::divider_width();
    let mirrored =
        state.layout.rail_layout.side_of(PanelKind::GitLog) != PanelKind::GitLog.default_side();

    // 计算给定"面板 body 外框(区)矩形"下的 diff pane 矩形。放大态与非放大
    // 态只差这个输入矩形,分块逻辑共用。横向口径与 `content_pane_bounds_for`
    // 完全一致(用 `pair_content_width(区宽)` 作为可分配的配对宽后按 split 分),
    // 纵向额外按 `git_log_file_diff_split` 再上下分一次、并扣掉固定头部与
    // 横向分割线。
    let compute = |inx: f32, iny: f32, inw: f32, inh: f32| -> (f32, f32, f32, f32) {
        // 横向:row![list | divider | content] 按 git_log_split 分。`pair_w`
        // 传"扣过中间固定分隔线之后的可分配内容宽"(`FillPortion` 在扣掉分隔
        // 线后才按权重分),同 `content_pane_bounds_for` 用 `pair_x0_and_width`
        // (内部 `pair_content_width`)的口径;x 再补 project_pane 左 padding。
        //
        // 内容列(`right_box`)左右各有 `project_pane` 的 8px 内边距,diff
        // pane 是它们**之内**的盒子。之前只给 x 补了左内边距、宽度却仍取整条
        // `content_w`,于是直角原生 webview 比实际渲染的 pane 宽出左右内边距
        // 之和(16px),右缘越过 pane 边界盖住区外框/相邻栏(2026-09-30
        // "git log diff 窗口溢出")。宽度必须同样扣掉左右内边距。
        let pair_w = pair_content_width(inw);
        let cols = pair_columns(pair_w, state.dims.git_log_split, mirrored);
        let x = inx + p.padding.left + cols.content_x;
        let w = (cols.content_w - p.padding.left - p.padding.right).max(0.0);

        // 纵向:body 顶起 padding.top,content 列 = 固定头部 + 上 portion +
        // 横向分割线 + 下 portion。整列高 = body 高 - 上下 padding。
        let ph = (inh - p.padding.top - p.padding.bottom).max(0.0);
        let header_h = theme::geometry::git_log_diff_header_h_px();
        let remaining = (ph - header_h - divider).max(0.0);
        let (top_portion, bottom_portion) =
            crate::workspace::split_portions(state.dims.git_log_file_diff_split);
        let total = (top_portion + bottom_portion) as f32;
        let bottom_h = if total > 0.0 {
            remaining * bottom_portion as f32 / total
        } else {
            0.0
        };
        let top_h = (remaining - bottom_h).max(0.0);
        let y = iny + p.padding.top + header_h + top_h + divider;
        let h = bottom_h.max(0.0);

        (x, y, w, h)
    };

    if let Some(maximized) = state.maximized {
        let showing_side = match maximized {
            MaximizedPane::Left => Side::Left,
            MaximizedPane::Right => Side::Right,
        };
        if side != showing_side {
            return zero();
        }
        // 放大态:`left_panel_area`/`right_panel_area` 的 `maximized` 分支跳过
        // zone 的 margin/padding(`maximize_overlay` 的金色描边盒已经把内容
        // 整体框住),面板 body 直接铺满 `maximized_box_x_range` 给出的金框
        // 盒子。所以这里直接用盒子的整宽整高,**不掺 zone margin**——旧实现
        // 掺了它,右缘恰好顶到金框(还叠加了上面那 16px 宽度溢出),直角
        // webview 会戳出半径 10 的圆角;纵向又重复扣了一遍
        // `maximize_overlay_padding`/`status_bar_height`,diff pane 比实际
        // 渲染的短一截。内容列自带的 8px 内边距已经能在金框内侧留出安全
        // 间隙(半径 10 的圆角在 8px 内缩处已收回)。
        let (x0, avail_w) = maximized_box_x_range(window_width);
        let inx = x0;
        let inw = avail_w.max(0.0);
        let iny = byteui::theme::geometry::top_bar_height()
            + byteui::theme::geometry::maximize_overlay_padding();
        let inh = maximized_box_height(window_height).max(0.0);
        return compute(inx, iny, inw, inh);
    }

    let m = match side {
        Side::Left => theme::region::left_zone().margin,
        Side::Right => theme::region::right_zone().margin,
    };
    // zone 外框自己还有 1px 内边距(`left_zone`/`right_zone` 的 padding),
    // 面板 body 在它**之内**;直角 webview 必须跟着内缩,否则会盖住这圈
    // 内边距、戳出外框(同 `usage_content_pane_bounds_for` 的处理)。
    let zone_pad = match side {
        Side::Left => theme::region::left_zone().padding.left,
        Side::Right => theme::region::right_zone().padding.left,
    };
    // GitLog body 是**区内的一个整体**(`row![list | divider | content]` 直接
    // 就是面板内容),区宽即 body 外框——横向起点从面板区左沿量起(左栏 =
    // 图标栏宽;右栏 = 窗口宽 - 图标栏 - 右区),同 `pair_x0_and_width` 第一值。
    let zone_x0 = match side {
        Side::Left => byteui::theme::geometry::icon_rail_width(),
        Side::Right => {
            window_width
                - byteui::theme::geometry::icon_rail_width()
                - right_zone_width(window_width, state)
        }
    };
    let zone_raw_w = match side {
        Side::Left => left_zone_width(window_width, state),
        Side::Right => right_zone_width(window_width, state),
    };
    let inx = zone_x0 + m.left + zone_pad;
    let iny = byteui::theme::geometry::top_bar_height() + m.top + zone_pad;
    let inw = (zone_raw_w - m.left - m.right - zone_pad * 2.0).max(0.0);
    // 纵向底:body 底 = zone 内框底(区底再内缩 zone_pad);`compute` 里已扣
    // 过 body 自己的 `padding.bottom`,这里只把 zone_pad 一并算进去。
    let inh = (window_height
        - byteui::theme::geometry::top_bar_height()
        - byteui::theme::geometry::footbar_height()
        - m.top
        - m.bottom
        - zone_pad * 2.0)
        .max(0.0);
    compute(inx, iny, inw, inh)
}

/// 两栏面板(Usage、CodeHealth、Todo)的内容侧 webview 几何参数;GroupChat 也走
/// 这里,只是固定 `list_visible = false`(单列,不参与分栏)。
struct PairPane {
    kind: PanelKind,
    /// 列表列占比(`dims.usage_split` / `dims.codehealth_split` / `dims.todo_split`)。
    split: f32,
    /// 内容顶部要让出的原生面板头高度。
    chrome_top: f32,
    content_desired: bool,
    list_visible: bool,
    /// `true` = "内容在前、列表在后"(Usage、CodeHealth);`false` = "列表在前、
    /// 内容在后"(Todo)。非镜像时决定 `pair_columns` 的 `mirrored` 参数。
    content_first: bool,
}

/// 用量面板内容侧 Preact webview 矩形(上/左/宽/高,逻辑像素),供 main.rs
/// 摆放固定单槽的图表 webview 用。
///
/// 与 `git_log_diff_pane_bounds_for` 同谱系(zone/镜像/放大态处理一致),
/// 但只有一层配对(内容|分隔线|筛选栏,"内容在前、列表在后",`mirrored`
/// 要取反——同 `content_pane_bounds_for` 里 `PanelKind::Conversations`
/// 分支的处理手法)而非 GitLog 那样的两层嵌套。内容顶部还要再扣掉面板头
/// (图标+"用量"标题+收起按钮,继续留在原生 iced)的固定高度——webview
/// 只覆盖头部**以下**的内容区,见 `theme::geometry::usage_content_chrome_top_px`。
///
/// `content_desired`:该侧当前是否该挂载这个 webview(`!ws_state.loading()`,
/// 由调用方——`preview_desired`——算好传入,统计中时原生 iced 播放
/// `math_curve` 动画,webview 不挂载)。`list_visible`:agent 筛选栏这一列
/// 是否参与分栏(`ws_state.has_agent_filter() && !state.dims.usage_list_
/// collapsed`,同样由调用方算好传入)——两者都依赖 workspace 业务数据,
/// 本函数只吃 `&ShellState` 够不到。`list_visible` 为假时内容独占整条
/// 配对宽,不经 `pair_columns` 分栏(同 `content_pane_bounds_for` 里
/// `files_tree_collapsed`/`project_list_collapsed` 分支的处理手法)。
///
/// 不可摆放(`!content_desired` / 该侧收起 / 不是 Usage / 放大的是另一侧)
/// 时返回零尺寸矩形。
pub fn usage_content_pane_bounds_for(
    side: Side,
    window_width: f32,
    window_height: f32,
    state: &ShellState,
    content_desired: bool,
    list_visible: bool,
) -> (f32, f32, f32, f32) {
    pair_content_pane_bounds_for(
        side,
        window_width,
        window_height,
        state,
        PairPane {
            kind: PanelKind::Usage,
            split: state.dims.usage_split,
            chrome_top: theme::geometry::usage_content_chrome_top_px(),
            content_desired,
            list_visible,
            content_first: true,
        },
    )
}

/// 代码健康度内容侧 webview 矩形。与用量面板同构("内容在前、列表在后"),
/// 差别:分类导航列恒存在(`list_visible = true`),内容列顶部没有原生面板头
/// (`chrome_top = 0`,原生 `content_pane` 不画头),分栏占比用
/// `dims.codehealth_split`。不可摆放(`!content_desired` / 该侧收起 / 不是
/// CodeHealth / 放大的是另一侧)时返回零尺寸矩形。
pub fn codehealth_content_pane_bounds_for(
    side: Side,
    window_width: f32,
    window_height: f32,
    state: &ShellState,
    content_desired: bool,
) -> (f32, f32, f32, f32) {
    pair_content_pane_bounds_for(
        side,
        window_width,
        window_height,
        state,
        PairPane {
            kind: PanelKind::CodeHealth,
            split: state.dims.codehealth_split,
            chrome_top: 0.0,
            content_desired,
            list_visible: true,
            content_first: true,
        },
    )
}

/// Todo 面板内容区 webview 矩形。与用量 / 代码健康度同走 `pair_content_pane_bounds_for`,
/// 差别:Todo 是"**列表在前、内容在后**"(`content_first = false`);列表列可收起
/// (`dims.todo_list_collapsed`,收起后内容独占整条配对宽);内容列顶部让出原生
/// tab 行的固定高度。列表 webview 自己绘制顶部 1px 分割线，覆盖同位置的原生分割线，
/// 避免子视图的像素取整盖住原生线；看板视图仍使用原生分割线。
/// 不可摆放(`!content_desired` / 该侧收起 / 不是 Todo / 放大的是另一侧)时返回零
/// 尺寸矩形;看板视图由调用方(`preview_desired`)令 `content_desired = false`。
pub fn todo_content_pane_bounds_for(
    side: Side,
    window_width: f32,
    window_height: f32,
    state: &ShellState,
    content_desired: bool,
) -> (f32, f32, f32, f32) {
    pair_content_pane_bounds_for(
        side,
        window_width,
        window_height,
        state,
        PairPane {
            kind: PanelKind::Todo,
            split: state.dims.todo_split,
            // 顶部分割线由网页的 border-top 绘制，占据原生线相同的 1px。
            chrome_top: theme::geometry::todo_top_row_h_px() - 1.0,
            content_desired,
            list_visible: !state.dims.todo_list_collapsed,
            content_first: false,
        },
    )
}

/// 群聊面板聊天详情侧 webview 矩形(左侧;右侧是原生群列表列),顶部无原生头
/// (`chrome_top = 0`,成员条/消息/输入框都在 webview 里)。与用量 / 代码健康度
/// 同构("内容在前、列表在后",`content_first = true`),差别:群列表列可收起
/// (`dims.group_chat_list_collapsed`,收起后详情独占整条配对宽)。与用量面板
/// "无筛选栏时内容独占整宽"同一个分支(`list_visible = false`)。不可摆放
/// (`!content_desired` / 该侧收起 / 不是 GroupChat / 放大的是另一侧)时返回零
/// 尺寸矩形。
pub fn group_chat_content_pane_bounds_for(
    side: Side,
    window_width: f32,
    window_height: f32,
    state: &ShellState,
    content_desired: bool,
    list_visible: bool,
) -> (f32, f32, f32, f32) {
    pair_content_pane_bounds_for(
        side,
        window_width,
        window_height,
        state,
        PairPane {
            kind: PanelKind::GroupChat,
            split: state.dims.group_chat_split,
            chrome_top: 0.0,
            content_desired,
            list_visible,
            content_first: true,
        },
    )
}

/// 共享实现,见 [`usage_content_pane_bounds_for`] / [`codehealth_content_pane_bounds_for`] /
/// [`todo_content_pane_bounds_for`] / [`group_chat_content_pane_bounds_for`]。
fn pair_content_pane_bounds_for(
    side: Side,
    window_width: f32,
    window_height: f32,
    state: &ShellState,
    pane: PairPane,
) -> (f32, f32, f32, f32) {
    let zero = || (0.0, 0.0, 0.0, 0.0);
    let kind = match side {
        Side::Left => state.left_view,
        Side::Right => state.right_view,
    };
    let collapsed = match side {
        Side::Left => state.left_collapsed,
        Side::Right => state.right_collapsed,
    };
    if !pane.content_desired || collapsed || kind != pane.kind {
        return zero();
    }
    let mirrored = state.layout.rail_layout.side_of(pane.kind) != pane.kind.default_side();
    let chrome_top = pane.chrome_top;

    // 区圆角 = 区圆角半径 - 区内边距;左右各内缩区内边距、底部内缩「内边距 +
    // 圆角半径」,是为让直角原生子视图(webview)停在区间圆弧起点之上、不戳出
    // 面板圆角(见下方 `inx`/`inh` 处理)。顶部同理:没有原生面板头兜底时
    // (`chrome_top` < 「内边距 + 圆角半径」,目前是代码健康度内容列与群聊
    // 详情列),webview 也得自己让出这段,否则顶部两个直角会盖住面板顶部圆角——
    // 底部已处理,这里把顶部也补对称(放大态由 `CORNER_INSET` 统一处理,不参与)。
    let zone = match side {
        Side::Left => theme::region::left_zone(),
        Side::Right => theme::region::right_zone(),
    };
    let pad = zone.padding.left;
    let corner_r = zone
        .border
        .map(|b| (b.radius.bottom_left - zone.padding.bottom).max(0.0))
        .unwrap_or(0.0);
    // 给定"面板区外框(区)矩形" → 内容矩形。放大态与非放大态只差这个输入
    // 矩形,分块逻辑共用(同 `git_log_diff_pane_bounds_for` 的 `compute` 手法)。
    // `top_inset` 为该分支下 webview 顶部应让出的高度(原生面板头或圆角内缩)。
    let compute =
        |inx: f32, iny: f32, inw: f32, inh: f32, top_inset: f32| -> (f32, f32, f32, f32) {
            let (x, w) = if pane.list_visible {
                let pair_w = pair_content_width(inw);
                let cols = pair_columns(
                    pair_w,
                    pane.split,
                    if pane.content_first {
                        !mirrored
                    } else {
                        mirrored
                    },
                );
                (inx + cols.content_x, cols.content_w.max(0.0))
            } else {
                (inx, inw.max(0.0))
            };
            let y = iny + top_inset;
            let h = (inh - top_inset).max(0.0);
            (x, y, w, h)
        };

    if let Some(maximized) = state.maximized {
        let showing_side = match maximized {
            MaximizedPane::Left => Side::Left,
            MaximizedPane::Right => Side::Right,
        };
        if side != showing_side {
            return zero();
        }
        // 放大态外框是 `maximize_overlay` 的金色圆角描边盒(radius 10),不是
        // `left_zone`/`right_zone`(border width 0、margin 单侧为 0,专为
        // 分栏态"贴边不描边"设计)。分栏态那份 margin 拿来当这里的内容内缩
        // 会让内容矩形的角贴在描边盒的直角坐标上,而描边盒转角是圆弧——
        // 贴边的那一角会戳出圆弧之外。改用 `content_pane_bounds_for`/
        // `left_list_pane_bounds_for` 同款的四边固定内缩(`x0 + 8.0`/
        // `avail_w - 16.0`),不再复用分栏态 margin。
        const CORNER_INSET: f32 = 8.0;
        let (x0, avail_w) = maximized_box_x_range(window_width);
        let inx = x0 + CORNER_INSET;
        let inw = (avail_w - CORNER_INSET * 2.0).max(0.0);
        let iny = byteui::theme::geometry::top_bar_height()
            + byteui::theme::geometry::maximize_overlay_padding()
            + CORNER_INSET;
        let inh = (maximized_box_height(window_height)
            - byteui::theme::geometry::maximize_overlay_padding()
            - byteui::theme::geometry::status_bar_height()
            - CORNER_INSET * 2.0)
            .max(0.0);
        // 放大态 `iny` 已含 `CORNER_INSET`,顶部圆角已由它兜底;这里只补原生
        // 面板头(`chrome_top`,代码健康度/群聊为 0,放大态用不上)。
        return compute(inx, iny, inw, inh, chrome_top);
    }

    let m = match side {
        Side::Left => theme::region::left_zone().margin,
        Side::Right => theme::region::right_zone().margin,
    };
    let zone_x0 = match side {
        Side::Left => byteui::theme::geometry::icon_rail_width(),
        Side::Right => {
            window_width
                - byteui::theme::geometry::icon_rail_width()
                - right_zone_width(window_width, state)
        }
    };
    let zone_raw_w = match side {
        Side::Left => left_zone_width(window_width, state),
        Side::Right => right_zone_width(window_width, state),
    };
    // webview 是直角原生子视图,恒盖在 iced 之上:左右各内缩区内边距,底部内缩
    // 「内边距 + 圆角半径」,让矩形停在圆弧起点之上;顶部的内缩由 `top_inset`
    // 在 `compute` 里统一处理(与底部对称)。`pad`/`corner_r` 已在上方定义。
    let inx = zone_x0 + m.left + pad;
    let iny = byteui::theme::geometry::top_bar_height() + m.top;
    let inw = (zone_raw_w - m.left - m.right - pad * 2.0).max(0.0);
    let inh = (window_height
        - iny
        - m.bottom
        - pad
        - corner_r
        - byteui::theme::geometry::footbar_height())
    .max(0.0);
    // 顶部内缩:原生面板头(`chrome_top`)已占用顶部时由它兜底(用量/Todo 走
    // 这条);没有原生头(代码健康度内容列 / 群聊详情列,`chrome_top` 为 0)
    // 则让出「内边距 + 圆角半径」,与底部对称——否则直角 webview 会盖住面板
    // 顶部圆角(底部 `inh` 已内缩同款)。
    let top_inset = chrome_top.max(pad + corner_r);
    compute(inx, iny, inw, inh, top_inset)
}

/// 逻辑 x 是否落在左侧文件预览内容区列内。焦点路由用:点击落在
/// 该列 → 键盘交给 webview;落在别处 → 交回窗口(终端)。
///
/// 放大态(Task 5):右侧被放大时左侧内容不可见,恒不落在预览列;左侧被
/// 放大时按 `maximize_overlay` 实际渲染的更大盒子重新换算横向范围。
/// 逻辑 x 是否落在某一侧的预览列内,是则返回命中的面板种类;焦点路由
/// (`main.rs`)据此决定把键盘交给哪个 webview 池(`Web` → 浏览器池,
/// `Files`/`Project` → 预览池)、以及 `active_preview_webview_id` 该查
/// `ws.preview` 还是 `ws.project_preview`。
///
/// 2026-08-19 Stage 4a 审阅后修订:此前只查 `state.left_view`,`Project`
/// 挪到右栏后点击其预览列不会被识别;现在左右两侧各自独立判断。
///
/// `Web` 分支保留原有近似(整个 zone 都算预览列,不细分收藏夹展开时的
/// 精确切分——延续现状)。
pub fn is_in_content_column(x: f32, window_width: f32, state: &ShellState) -> Option<PanelKind> {
    for side in [Side::Left, Side::Right] {
        let collapsed = match side {
            Side::Left => state.left_collapsed,
            Side::Right => state.right_collapsed,
        };
        if collapsed {
            continue;
        }
        let kind = match side {
            Side::Left => state.left_view,
            Side::Right => state.right_view,
        };
        if let Some(maximized) = state.maximized {
            let showing_side = match maximized {
                MaximizedPane::Left => Side::Left,
                MaximizedPane::Right => Side::Right,
            };
            if side != showing_side {
                continue;
            }
            let (x0, avail_w) = maximized_box_x_range(window_width);
            let mirrored = state.layout.rail_layout.side_of(kind) != kind.default_side();
            let hit = match kind {
                PanelKind::Files => {
                    if state.dims.files_tree_collapsed {
                        // 收起文件树:内容拿满放大盒子整宽,整条都算预览列。
                        x >= x0 && x < x0 + avail_w
                    } else {
                        let cols = pair_columns(
                            pair_content_width(avail_w),
                            state.dims.files_split,
                            mirrored,
                        );
                        x >= x0 + cols.content_x && x < x0 + cols.content_x + cols.content_w
                    }
                }
                PanelKind::Web | PanelKind::App(_) => x >= x0 && x < x0 + avail_w,
                PanelKind::Project => {
                    if state.dims.project_list_collapsed {
                        // 收起列表列:内容拿满放大盒子整宽,整条都算预览列。
                        x >= x0 && x < x0 + avail_w
                    } else {
                        let cols = pair_columns(
                            pair_content_width(avail_w),
                            state.dims.project_split,
                            mirrored,
                        );
                        x >= x0 + cols.content_x && x < x0 + cols.content_x + cols.content_w
                    }
                }
                _ => false,
            };
            if hit {
                return Some(kind);
            }
            continue;
        }
        let (zone_x0, zone_w) = pair_x0_and_width(side, window_width, state);
        let mirrored = state.layout.rail_layout.side_of(kind) != kind.default_side();
        let hit = match kind {
            PanelKind::Files => {
                if state.dims.files_tree_collapsed {
                    // 收起文件树:内容拿满整条配对宽,整条都算预览列。
                    x >= zone_x0 && x < zone_x0 + zone_w
                } else {
                    let cols = pair_columns(zone_w, state.dims.files_split, mirrored);
                    x >= zone_x0 + cols.content_x && x < zone_x0 + cols.content_x + cols.content_w
                }
            }
            PanelKind::Web | PanelKind::App(_) => x >= zone_x0 && x < zone_x0 + zone_w,
            PanelKind::Project => {
                if state.dims.project_list_collapsed {
                    // 收起列表列:内容拿满整条配对宽,整条都算预览列。
                    x >= zone_x0 && x < zone_x0 + zone_w
                } else {
                    let cols = pair_columns(zone_w, state.dims.project_split, mirrored);
                    x >= zone_x0 + cols.content_x && x < zone_x0 + cols.content_x + cols.content_w
                }
            }
            _ => false,
        };
        if hit {
            return Some(kind);
        }
    }
    None
}

/// 收藏夹侧栏的最小宽度。
pub(crate) const MIN_BOOKMARKS_WIDTH: f32 = 160.0;

/// 收藏夹侧栏的实际宽度:取用户设定值;面板很窄时让步,给网页至少留 40%。
/// `pair_w` 是扣掉分隔线后的两栏总宽。视图与原生 webview 摆位都用它。
pub(crate) fn bookmarks_width(pair_w: f32, preferred: f32) -> f32 {
    let max = (pair_w * 0.6).max(0.0);
    preferred.max(MIN_BOOKMARKS_WIDTH).min(max)
}

/// 首页右栏两栏(网页 + 收藏夹)的总宽,已扣掉中间分隔线。
pub(crate) fn home_browser_pair_width(window_width: f32) -> f32 {
    let rail = byteui::theme::geometry::icon_rail_width();
    let sidebar = byteui::theme::geometry::h0_sidebar_width();
    let m = crate::theme::region::right_zone().margin;
    let zone = window_width
        - rail
        - sidebar
        - byteui::theme::geometry::divider_width()
        - rail
        - m.left
        - m.right;
    pair_content_width(zone.max(0.0))
}

/// 首页全局浏览器的网页矩形 `(x, y, w, h)`(逻辑像素)。原生子视图盖在 iced 之上,
/// 收藏夹侧栏打开时(`bookmarks` = 侧栏实际宽度)必须让出它和分隔线,否则侧栏看不见。
pub(crate) fn home_browser_rect(
    window_width: f32,
    window_height: f32,
    find_extra: f32,
    bookmarks: Option<f32>,
) -> (f32, f32, f32, f32) {
    let rail = byteui::theme::geometry::icon_rail_width();
    let sidebar = byteui::theme::geometry::h0_sidebar_width();
    let divider = byteui::theme::geometry::divider_width();
    let chrome = byteui::theme::geometry::browser_chrome_top_px() + find_extra;
    let m = crate::theme::region::right_zone().margin;
    let x = rail + sidebar + divider + m.left + 8.0;
    let full = window_width - rail - sidebar - divider - rail - m.left - m.right - 16.0;
    let reserved = bookmarks.map_or(0.0, |width| width + divider);
    let w = (full - reserved).max(0.0);
    let y = byteui::theme::geometry::top_bar_height() + m.top + chrome;
    let h = (window_height
        - byteui::theme::geometry::top_bar_height()
        - byteui::theme::geometry::footbar_height()
        - m.top
        - m.bottom
        - chrome
        - 8.0)
        .max(0.0);
    (x, y, w, h)
}

/// 浏览器面板两栏的左边界与总宽(扣过分隔线),放大态按放大盒子算。
pub(crate) fn browser_columns_x0_and_width(
    side: Side,
    window_width: f32,
    state: &ShellState,
) -> (f32, f32) {
    let showing = match state.maximized {
        Some(MaximizedPane::Left) => Some(Side::Left),
        Some(MaximizedPane::Right) => Some(Side::Right),
        None => None,
    };
    if showing == Some(side) {
        let (x0, avail_w) = maximized_box_x_range(window_width);
        return (x0, pair_content_width(avail_w));
    }
    let (x0, _) = pair_x0_and_width(side, window_width, state);
    let zone_w = match side {
        Side::Left => left_zone_width(window_width, state),
        Side::Right => right_zone_width(window_width, state),
    };
    (x0, pair_content_width(zone_w))
}

/// 逻辑点击 `(x, y)` 是否落在浏览器面板的 **webview 内容区**(不含 iced
/// chrome:页签栏 / 地址栏 / 查找条)。用于鼠标按下的键盘焦点路由:只有点进
/// 真正的内容区才把键盘焦点交给 webview;点地址栏等 chrome 时返回 `false`,
/// 焦点留给 iced(否则地址栏拿不到键盘、无法输入/粘贴)。
///
/// 与 [`is_in_content_column`] 的差别只在纵向——那个函数只判 x,把整个
/// Web 面板区(含 chrome)都算"内容列"。这里用 [`content_pane_bounds_for`]
/// 的真实内容矩形(其 y 已从 `browser_chrome_top_px()` 往下起算)做精确命中。
pub fn point_in_browser_content(
    x: f32,
    y: f32,
    window_width: f32,
    window_height: f32,
    state: &ShellState,
) -> bool {
    for side in [Side::Left, Side::Right] {
        let kind = match side {
            Side::Left => state.left_view,
            Side::Right => state.right_view,
        };
        if kind != PanelKind::Web {
            continue;
        }
        let (x0, y0, w, h) = content_pane_bounds_for(side, window_width, window_height, state);
        if w > 0.0 && h > 0.0 && x >= x0 && x < x0 + w && y >= y0 && y < y0 + h {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{PanelDims, ShellLayout};
    use crate::chrome::rail;

    fn test_state() -> ShellState {
        ShellState {
            layout: ShellLayout::default(),
            dims: PanelDims::default(),
            left_view: PanelKind::Files,
            left_collapsed: false,
            right_view: PanelKind::Agent,
            right_collapsed: false,
            browser_bookmarks_open: false,
            browser_find_extra_px: 0.0,
            maximized: None,
        }
    }

    #[test]
    fn resizing_the_window_only_resizes_the_page_not_the_bookmarks() {
        let mut state = test_state();
        state.left_view = PanelKind::Web;
        state.dims.left_width = 700.0;
        state.browser_bookmarks_open = true;
        let narrow = content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state).2;
        state.dims.left_width = 900.0;
        let wide = content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state).2;
        assert_eq!(wide - narrow, 200.0);
    }

    #[test]
    fn maximized_page_leaves_room_for_the_bookmarks() {
        let mut state = test_state();
        state.left_view = PanelKind::Web;
        state.maximized = Some(MaximizedPane::Left);
        let full = content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state).2;
        state.browser_bookmarks_open = true;
        let shared = content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state).2;
        assert!(full - shared >= state.dims.browser_bookmarks_width);
    }

    #[test]
    fn bookmarks_yield_when_the_panel_is_narrow() {
        assert_eq!(bookmarks_width(1000.0, 280.0), 280.0);
        assert_eq!(bookmarks_width(1000.0, 50.0), MIN_BOOKMARKS_WIDTH);
        assert_eq!(bookmarks_width(300.0, 280.0), 180.0);
    }

    // ---- bytehost A4b1:应用面板 ----

    fn app_state(id: &str) -> (ShellState, crate::app::AppSlot) {
        let slot = crate::app::AppSlot::intern(id).unwrap();
        let mut state = test_state();
        state
            .layout
            .rail_layout
            .sync_apps(&[slot], crate::app::Side::Left);
        state.left_view = PanelKind::App(slot);
        (state, slot)
    }

    #[test]
    fn app_view_spans_the_whole_zone_with_no_chrome() {
        let (state, _) = app_state("geo-app-a");
        let (x, y, w, h) = content_pane_bounds_for(Side::Left, 1440.0, 900.0, &state);
        let m = theme::region::left_zone().margin;
        assert_eq!(x, byteui::theme::geometry::icon_rail_width() + 8.0 + m.left);
        assert_eq!(w, left_zone_width(1440.0, &state) - 16.0 - m.left - m.right);
        assert_eq!(
            y,
            byteui::theme::geometry::top_bar_height() + m.top,
            "没有 chrome 高度"
        );
        assert_eq!(
            h,
            900.0 - y - m.bottom - byteui::theme::geometry::footbar_height(),
            "底部扣 footbar"
        );
    }

    #[test]
    fn app_view_is_hidden_when_collapsed_or_covered_by_the_other_sides_maximize() {
        let (state, _) = app_state("geo-app-b");
        let collapsed = ShellState {
            left_collapsed: true,
            ..state.clone()
        };
        assert_eq!(
            content_pane_bounds_for(Side::Left, 1440.0, 900.0, &collapsed),
            (0.0, 0.0, 0.0, 0.0)
        );
        let covered = ShellState {
            maximized: Some(MaximizedPane::Right),
            ..state
        };
        assert_eq!(
            content_pane_bounds_for(Side::Left, 1440.0, 900.0, &covered),
            (0.0, 0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn a_maximized_app_view_fills_the_maximize_box() {
        let (state, _) = app_state("geo-app-c");
        let state = ShellState {
            maximized: Some(MaximizedPane::Left),
            ..state
        };
        let (x, y, w, h) = content_pane_bounds_for(Side::Left, 1440.0, 900.0, &state);
        let (x0, avail_w) = maximized_box_x_range(1440.0);
        assert_eq!((x, w), (x0 + 8.0, avail_w - 16.0));
        assert!(y > 0.0 && h > 0.0);
    }

    #[test]
    fn clicks_inside_an_app_column_are_routed_to_that_app() {
        let (state, slot) = app_state("geo-app-d");
        assert_eq!(
            is_in_content_column(400.0, 1440.0, &state),
            Some(PanelKind::App(slot))
        );
    }

    #[test]
    fn content_pane_bounds_is_inside_left_content_column() {
        // 左面板区 640 宽,项目树占 0.35(=224),预览内容区在其右侧(过分隔线)。
        let state = test_state();
        let (x, y, w, h) = content_pane_bounds_for(Side::Left, 1440.0, 900.0, &state);
        let list_w = state.dims.left_width * state.dims.files_split;
        let col_start = byteui::theme::geometry::icon_rail_width()
            + list_w
            + byteui::theme::geometry::divider_width();
        assert!(x >= col_start && x < col_start + 16.0, "x={x}");
        assert!((380.0..=420.0).contains(&w), "w={w}");
        assert!(
            (y - (78.0 + theme::region::left_zone().margin.top)).abs() < 0.1,
            "y={y}(顶栏 40 + tab 栏 38 + left_zone 上 margin 之下,地址栏已去)"
        );
        assert!(h > 700.0 && h < 900.0 - y, "h={h}");
    }

    #[test]
    fn content_pane_bounds_conversations_review_content_is_first_when_not_mirrored() {
        // app.rs 的 PanelKind::Conversations 分支(zone 渲染,`else` 臂):
        // 未镜像时渲染顺序是 [review, divider, list]——跟 pair_columns 的
        // 内建默认("mirrored=false → list 先")相反,所以必须传 `!mirrored`
        // (同 Web 收藏夹那处的手法),否则 webview 会摆到列表底下而不是
        // 列表前面。
        let state = ShellState {
            left_view: PanelKind::Conversations,
            ..test_state()
        };
        let (x, _y, w, _h) = content_pane_bounds_for(Side::Left, 1440.0, 900.0, &state);
        let m = theme::region::left_zone().margin;
        let col_start = byteui::theme::geometry::icon_rail_width() + m.left;
        assert!(
            x >= col_start && x < col_start + 16.0,
            "非镜像态 review 内容应紧贴面板区左边界(pair 里第一个元素): x={x}"
        );
        assert!(w > 200.0, "w={w}");
    }

    #[test]
    fn content_pane_bounds_conversations_zero_when_left_collapsed() {
        let state = ShellState {
            left_view: PanelKind::Conversations,
            left_collapsed: true,
            ..test_state()
        };
        assert_eq!(
            content_pane_bounds_for(Side::Left, 1440.0, 900.0, &state),
            (0.0, 0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn content_pane_bounds_web_view_spans_whole_left_zone() {
        // Web 视图(左栏最底部 Globe 按钮)没有配对,预览内容区从图标栏右侧起
        // 占满左面板区。
        let state = ShellState {
            left_view: PanelKind::Web,
            ..test_state()
        };
        let (x, _, w, _) = content_pane_bounds_for(Side::Left, 1440.0, 900.0, &state);
        let m = theme::region::left_zone().margin;
        let left_w = left_zone_width(1440.0, &state);
        assert_eq!(x, byteui::theme::geometry::icon_rail_width() + 8.0 + m.left);
        assert_eq!(w, left_w - 16.0 - m.left - m.right);
    }

    #[test]
    fn point_in_browser_content_excludes_the_iced_chrome() {
        // 地址栏/页签栏是 iced chrome:点那里不能把键盘焦点路由给 webview,
        // 否则地址栏拿不到 ⌘V 粘贴/键入。这里钉住纵向判定——chrome 之上
        // false、内容区之内 true。
        let state = ShellState {
            left_view: PanelKind::Web,
            ..test_state()
        };
        let (x0, y0, w, h) = content_pane_bounds_for(Side::Left, 1440.0, 900.0, &state);
        assert!(w > 0.0 && h > 0.0);
        let inside_x = x0 + w * 0.5;
        // 内容区正中央:true。
        assert!(point_in_browser_content(
            inside_x,
            y0 + h * 0.5,
            1440.0,
            900.0,
            &state
        ));
        // 内容区上沿(紧贴 chrome 下边):仍算内容。
        assert!(point_in_browser_content(
            inside_x, y0, 1440.0, 900.0, &state
        ));
        // chrome 区(地址栏所在,内容区上沿之上):false。
        assert!(!point_in_browser_content(
            inside_x,
            y0 - 1.0,
            1440.0,
            900.0,
            &state
        ));
        // 顶栏(更靠上):false。
        assert!(!point_in_browser_content(
            inside_x,
            byteui::theme::geometry::top_bar_height() * 0.5,
            1440.0,
            900.0,
            &state
        ));
    }

    #[test]
    fn content_pane_bounds_files_collapsed_spans_whole_zone() {
        // 文件树收起(`files_tree_collapsed`)时,app.rs::panel_body 只渲染预览
        // 列拿满整条配对宽(无列表、无分隔线)。webview 必须跟着拿满原始区宽,
        // 而不是仍按 `files_split` 给树留比例宽 —— 这正是"收起后宽度不自动
        // 扩展"bug 的回归护栏:收起前后宽度应变宽。
        let open = ShellState {
            dims: PanelDims {
                files_tree_collapsed: false,
                ..PanelDims::default()
            },
            ..test_state()
        };
        let collapsed = ShellState {
            dims: PanelDims {
                files_tree_collapsed: true,
                ..PanelDims::default()
            },
            ..test_state()
        };
        let (_x_open, _y_open, w_open, _h_open) =
            content_pane_bounds_for(Side::Left, 1440.0, 900.0, &open);
        let (x_collapsed, _y_collapsed, w_collapsed, _h_collapsed) =
            content_pane_bounds_for(Side::Left, 1440.0, 900.0, &collapsed);
        let m = theme::region::left_zone().margin;
        let left_w = left_zone_width(1440.0, &collapsed);
        // 收起后与 Web 单栏同宽(整条区宽扣掉内边距与左右 margin),且比文件树
        // 展开时按 split 留下的内容宽更大。
        assert_eq!(
            x_collapsed,
            byteui::theme::geometry::icon_rail_width() + 8.0 + m.left
        );
        assert_eq!(w_collapsed, left_w - 16.0 - m.left - m.right);
        assert!(
            w_collapsed > w_open,
            "收起文件树后预览 webview 应比展开时更宽: w_collapsed={w_collapsed} w_open={w_open}"
        );
    }

    /// Project 面板同 Files 的 `files_tree_collapsed` 回归护栏:列表列收起
    /// (`project_list_collapsed`)后 `app.rs::panel_body` 用 `Length::Fill`
    /// 渲染预览(无列表、无分隔线),webview 必须跟着拿满原始区宽,而不是
    /// 仍按 `project_split` 给列表留比例宽——此前只有 Files 分支特判了收起
    /// 态,Project 分支漏做,收起左侧列表列后预览 webview 宽度冻结不变。
    #[test]
    fn content_pane_bounds_project_collapsed_spans_whole_zone() {
        let open = ShellState {
            left_view: PanelKind::Project,
            dims: PanelDims {
                project_list_collapsed: false,
                ..PanelDims::default()
            },
            ..test_state()
        };
        let collapsed = ShellState {
            left_view: PanelKind::Project,
            dims: PanelDims {
                project_list_collapsed: true,
                ..PanelDims::default()
            },
            ..test_state()
        };
        let (_x_open, _y_open, w_open, _h_open) =
            content_pane_bounds_for(Side::Left, 1440.0, 900.0, &open);
        let (x_collapsed, _y_collapsed, w_collapsed, _h_collapsed) =
            content_pane_bounds_for(Side::Left, 1440.0, 900.0, &collapsed);
        let m = theme::region::left_zone().margin;
        let left_w = left_zone_width(1440.0, &collapsed);
        assert_eq!(
            x_collapsed,
            byteui::theme::geometry::icon_rail_width() + 8.0 + m.left
        );
        assert_eq!(w_collapsed, left_w - 16.0 - m.left - m.right);
        assert!(
            w_collapsed > w_open,
            "收起列表列后预览 webview 应比展开时更宽: w_collapsed={w_collapsed} w_open={w_open}"
        );
    }

    /// `is_in_content_column` 同款回归护栏:列表列收起后整条配对宽都应
    /// 命中 `Project` 预览列(否则点击原列表列区域拿不到 webview 焦点)。
    #[test]
    fn is_in_content_column_project_collapsed_covers_whole_zone() {
        let state = ShellState {
            left_view: PanelKind::Project,
            dims: PanelDims {
                project_list_collapsed: true,
                ..PanelDims::default()
            },
            ..test_state()
        };
        let x_in_former_list = byteui::theme::geometry::icon_rail_width() + 40.0;
        assert_eq!(
            is_in_content_column(x_in_former_list, 1440.0, &state),
            Some(PanelKind::Project)
        );
        let far_right =
            byteui::theme::geometry::icon_rail_width() + left_zone_width(1440.0, &state) + 100.0;
        assert!(is_in_content_column(far_right, 1440.0, &state).is_none());
    }

    /// 放大态(Project 左放大)同款:列表列收起后 webview 拿满放大盒子整宽。
    #[test]
    fn content_pane_bounds_project_maximized_collapsed_spans_whole_box() {
        let state = ShellState {
            left_view: PanelKind::Project,
            dims: PanelDims {
                project_list_collapsed: true,
                ..PanelDims::default()
            },
            maximized: Some(MaximizedPane::Left),
            ..test_state()
        };
        let (x, _y, w, h) = content_pane_bounds_for(Side::Left, 1440.0, 900.0, &state);
        let (x0, avail_w) = maximized_box_x_range(1440.0);
        assert_eq!(x, x0 + 8.0);
        assert_eq!(w, (avail_w - 16.0).max(0.0));
        assert!(h > 100.0, "放大态应有高度: h={h}");
    }

    #[test]
    fn home_browser_rect_leaves_room_for_the_bookmarks_sidebar() {
        let closed = home_browser_rect(1600.0, 900.0, 0.0, None);
        let open = home_browser_rect(1600.0, 900.0, 0.0, Some(280.0));
        assert_eq!((open.0, open.1, open.3), (closed.0, closed.1, closed.3));
        assert_eq!(
            closed.2 - open.2,
            280.0 + byteui::theme::geometry::divider_width()
        );
    }

    #[test]
    fn content_pane_bounds_web_view_shrinks_when_bookmarks_open() {
        let closed = ShellState {
            left_view: PanelKind::Web,
            browser_bookmarks_open: false,
            browser_find_extra_px: 0.0,
            ..test_state()
        };
        let open = ShellState {
            left_view: PanelKind::Web,
            browser_bookmarks_open: true,
            browser_find_extra_px: 0.0,
            ..test_state()
        };
        let (_, _, w_closed, _) = content_pane_bounds_for(Side::Left, 1440.0, 900.0, &closed);
        let (x_open, y_open, w_open, h_open) =
            content_pane_bounds_for(Side::Left, 1440.0, 900.0, &open);
        assert!(
            w_open < w_closed,
            "收藏夹打开时网页内容应该让出侧栏宽度: w_open={w_open} w_closed={w_closed}"
        );
        // x/y/h 不受收藏夹开关影响——网页内容起点、高度不变,只是变窄。
        let (x_closed, y_closed, _, h_closed) =
            content_pane_bounds_for(Side::Left, 1440.0, 900.0, &closed);
        assert_eq!(x_open, x_closed);
        assert_eq!(y_open, y_closed);
        assert_eq!(h_open, h_closed);
    }

    /// 浏览器面板不随所在栏镜像:收藏夹恒在网页右侧,所以网页从区左边界开始。
    #[test]
    fn web_bookmarks_stay_right_of_the_page_in_the_right_column() {
        let mut state = ShellState {
            browser_bookmarks_open: true,
            browser_find_extra_px: 0.0,
            ..test_state()
        };
        state
            .layout
            .rail_layout
            .left
            .retain(|&k| k != PanelKind::Web);
        state.layout.rail_layout.right.push(PanelKind::Web);
        state.right_view = PanelKind::Web;

        let window_width = 1600.0;
        let (x, _, w, _) = content_pane_bounds_for(Side::Right, window_width, 900.0, &state);
        let mut closed = state.clone();
        closed.browser_bookmarks_open = false;
        let (x_closed, _, w_closed, _) =
            content_pane_bounds_for(Side::Right, window_width, 900.0, &closed);
        assert_eq!(x, x_closed, "收藏夹在右侧,打开它不移动网页左边界");
        assert!(w < w_closed);
    }

    #[test]
    fn content_pane_bounds_zero_when_left_collapsed() {
        let state = ShellState {
            left_collapsed: true,
            ..test_state()
        };
        assert_eq!(
            content_pane_bounds_for(Side::Left, 1440.0, 900.0, &state),
            (0.0, 0.0, 0.0, 0.0)
        );
    }

    /// Fix round 1 Critical:右侧被放大时,左侧 webview 必须归零——它是原生
    /// wry 子视图,不听 iced 的绘制顺序摆布,不归零会无视变暗遮罩径直叠在
    /// 最上面。
    #[test]
    fn content_pane_bounds_zero_when_right_maximized() {
        let state = ShellState {
            maximized: Some(MaximizedPane::Right),
            ..test_state()
        };
        assert_eq!(
            content_pane_bounds_for(Side::Left, 1440.0, 900.0, &state),
            (0.0, 0.0, 0.0, 0.0)
        );
    }

    /// Fix round 1 Critical:左侧被放大(Files 配对)时,webview 矩形必须
    /// 按 `maximize_overlay` 实际渲染的更大盒子换算,不能再用平时的
    /// `left_zone_width`(640)。用具体数字核对,不只看"落在范围内"：
    /// x0=byteui::theme::geometry::icon_rail_width()(44)+byteui::theme::geometry::maximize_overlay_padding()(40)=84,
    /// avail_w=1440-2*44-2*40=1272,pair_w=1272-8=1264,
    /// list_w=1264*0.35=442.4,x=84+442.4+8+8=542.4,w=1264*0.65-16=805.6;
    /// y0=byteui::theme::geometry::top_bar_height()(40)+40=80,y=80+38(byteui::theme::geometry::preview_chrome_top_px(),地址栏已去)=118,
    /// avail_h=900-40-80=780 - status_bar_height()(26,放大态预留)=754,
    /// h=754-38-8=708。
    #[test]
    fn content_pane_bounds_left_maximized_files_matches_overlay_geometry() {
        let state = ShellState {
            maximized: Some(MaximizedPane::Left),
            ..test_state()
        };
        let (x, y, w, h) = content_pane_bounds_for(Side::Left, 1440.0, 900.0, &state);
        assert!((x - 542.4).abs() < 0.1, "x={x}");
        assert!((y - 118.0).abs() < 0.1, "y={y}");
        assert!((w - 805.6).abs() < 0.1, "w={w}");
        assert!((h - 708.0).abs() < 0.1, "h={h}");
        // 明显区别于平时(非放大)的几何——不能巧合碰上同一个值。
        let normal = content_pane_bounds_for(Side::Left, 1440.0, 900.0, &test_state());
        assert_ne!((x, y, w, h), normal, "放大态几何必须和平时不同");
    }

    /// Fix round 1 Critical:左侧被放大(Web 视图,无配对)时同样要按放大盒子
    /// 换算。x=x0+8=92,w=avail_w-16=1256。
    #[test]
    fn content_pane_bounds_left_maximized_web_spans_whole_overlay_box() {
        let state = ShellState {
            left_view: PanelKind::Web,
            maximized: Some(MaximizedPane::Left),
            ..test_state()
        };
        let (x, _, w, _) = content_pane_bounds_for(Side::Left, 1440.0, 900.0, &state);
        assert!((x - 92.0).abs() < 0.1, "x={x}");
        assert!((w - 1256.0).abs() < 0.1, "w={w}");
    }

    /// Fix round 1 Critical:焦点路由与 webview 摆位必须用同一份放大态
    /// 几何——右侧放大时左侧列恒不可点中;左侧放大时命中范围要按放大盒子
    /// 的横向范围([534.4, 1356))判定,不是平时的 [280, 688)。
    #[test]
    fn preview_column_hit_test_respects_maximized_state() {
        let right_max = ShellState {
            maximized: Some(MaximizedPane::Right),
            ..test_state()
        };
        assert!(is_in_content_column(500.0, 1440.0, &right_max).is_none());

        let left_max = ShellState {
            maximized: Some(MaximizedPane::Left),
            ..test_state()
        };
        assert!(
            is_in_content_column(500.0, 1440.0, &left_max).is_none(),
            "500 在平时的预览列内,但放大盒子的列起点在 534.4 之后"
        );
        assert_eq!(
            is_in_content_column(600.0, 1440.0, &left_max),
            Some(PanelKind::Files)
        );
        assert!(is_in_content_column(1300.0, 1440.0, &left_max).is_some());
        assert!(is_in_content_column(1400.0, 1440.0, &left_max).is_none());
    }

    /// Stage 4a 跨栏拖拽:右栏面板被拖到左栏后成了 `left_view`。它们纯 iced
    /// 绘制、左区没有 webview 可摆,`content_pane_bounds` 必须返回空矩形
    /// 而不是命中 `_ => unreachable!`(GUI 拖拽核对抓到的崩溃)。
    ///
    /// `Conversations` 已从这里除名:2026-08-21 webview trace 改造后它跟
    /// Files/Project 一样挂 wry webview(即使被拖到左栏也返回真实 content
    /// 矩形,见 `content_pane_bounds_conversations_*` 两个测试)。
    #[test]
    fn content_pane_bounds_bare_for_right_panel_on_left() {
        for kind in [
            PanelKind::Agent,
            PanelKind::GroupChat,
            PanelKind::Usage,
            PanelKind::CodeHealth,
        ] {
            let state = ShellState {
                left_view: kind,
                ..test_state()
            };
            assert_eq!(
                content_pane_bounds_for(Side::Left, 1440.0, 900.0, &state),
                (0.0, 0.0, 0.0, 0.0),
                "左视图是右栏面板 {kind:?} 时应返回空矩形"
            );
            let left_max = ShellState {
                left_view: kind,
                maximized: Some(MaximizedPane::Left),
                ..test_state()
            };
            assert_eq!(
                content_pane_bounds_for(Side::Left, 1440.0, 900.0, &left_max),
                (0.0, 0.0, 0.0, 0.0),
                "放大态下左视图是右栏面板 {kind:?} 时同样应返回空矩形"
            );
        }
    }

    /// Stage 4a 跨栏拖拽:右栏面板当左视图时永不落在预览列(`is_in_content_column`
    /// 不得命中 `_ => unreachable!`)。
    #[test]
    fn is_in_content_column_false_for_right_panel_on_left() {
        for kind in [
            PanelKind::Agent,
            PanelKind::GroupChat,
            PanelKind::Conversations,
            PanelKind::Usage,
            PanelKind::CodeHealth,
        ] {
            let state = ShellState {
                left_view: kind,
                ..test_state()
            };
            assert!(
                is_in_content_column(500.0, 1440.0, &state).is_none(),
                "左视图是右栏面板 {kind:?} 时永不落在预览列"
            );
        }
    }

    #[test]
    fn content_pane_bounds_never_negative() {
        let state = test_state();
        let (_, _, w, h) = content_pane_bounds_for(Side::Left, 100.0, 50.0, &state);
        assert!(w >= 0.0 && h >= 0.0);
    }

    #[test]
    fn preview_column_hit_test() {
        // 窗口宽 1440:左图标栏 44 + 左面板区 640(项目树 0.35=224 + 分隔线 8)。
        // 预览内容列 = [273.2, 684)。
        let state = test_state();
        assert!(
            is_in_content_column(100.0, 1440.0, &state).is_none(),
            "落在项目树列"
        );
        assert_eq!(
            is_in_content_column(273.2, 1440.0, &state),
            Some(PanelKind::Files),
            "预览列左边界(过配对分隔线)"
        );
        assert_eq!(
            is_in_content_column(500.0, 1440.0, &state),
            Some(PanelKind::Files),
            "预览列内"
        );
        assert!(
            is_in_content_column(700.0, 1440.0, &state).is_none(),
            "已进右面板区"
        );
        assert!(
            is_in_content_column(1200.0, 1440.0, &state).is_none(),
            "右面板区内"
        );
    }

    #[test]
    fn preview_column_hit_test_left_collapsed_is_never_hit() {
        let state = ShellState {
            left_collapsed: true,
            ..test_state()
        };
        assert!(is_in_content_column(300.0, 1440.0, &state).is_none());
    }

    /// Stage 4b:Project 面板拖到右栏(镜像态)后,`is_in_content_column`
    /// 必须在右栏命中 `PanelKind::Project`——修正老实现只看 `left_view`、
    /// 右栏 Project 预览 webview 点击永远进不了预览池(拿不到键盘焦点)的
    /// 跨栏 bug。镜像态 content 渲染在配对最左(`content_x == 0`),命中区是
    /// `[x0, x0 + content_w)`。
    #[test]
    fn is_in_content_column_returns_project_when_project_on_right() {
        let state = ShellState {
            layout: ShellLayout {
                rail_layout: rail::RailLayout {
                    // Project 从默认左栏挪到右栏(10 个面板不重不漏),
                    // 保持 `side_of` 不变式——Project 只出现在右栏。
                    left: vec![
                        PanelKind::Todo,
                        PanelKind::Files,
                        PanelKind::GitLog,
                        PanelKind::Database,
                        PanelKind::Ssh,
                        PanelKind::Web,
                    ],
                    right: vec![
                        PanelKind::Project,
                        PanelKind::Agent,
                        PanelKind::Conversations,
                        PanelKind::Usage,
                    ],
                },
                ..ShellLayout::default()
            },
            right_view: PanelKind::Project,
            ..test_state()
        };
        let (x0, w) = pair_x0_and_width(Side::Right, 1440.0, &state);
        let cols = pair_columns(pair_content_width(w), state.dims.project_split, true);
        let inside = x0 + 10.0;
        assert!(
            inside < x0 + cols.content_w,
            "测试点必须落在右栏镜像 Project 的预览列内(inside={inside},x0={x0},content_w={})",
            cols.content_w
        );
        assert_eq!(
            is_in_content_column(inside, 1440.0, &state),
            Some(PanelKind::Project)
        );
        let list_side = x0 + cols.content_w + 10.0;
        assert!(
            is_in_content_column(list_side, 1440.0, &state).is_none(),
            "列表侧(内容右侧)不算预览列"
        );
    }

    /// 文件树收起 + Files 左放大:webview 拿满放大盒子整宽(无列表/分隔线),
    /// 与 Web 放大态同款。
    #[test]
    fn content_pane_bounds_files_maximized_collapsed_spans_whole_box() {
        let state = ShellState {
            dims: PanelDims {
                files_tree_collapsed: true,
                ..PanelDims::default()
            },
            maximized: Some(MaximizedPane::Left),
            ..test_state()
        };
        let (x, _y, w, h) = content_pane_bounds_for(Side::Left, 1440.0, 900.0, &state);
        let (x0, avail_w) = maximized_box_x_range(1440.0);
        assert_eq!(x, x0 + 8.0);
        assert_eq!(w, (avail_w - 16.0).max(0.0));
        assert!(h > 100.0, "放大态应有高度: h={h}");
    }

    /// 文件树收起:`is_in_content_column` 把整条配对宽都算预览列(否则点击
    /// 原来列表列的区域拿不到预览/webview 焦点)。
    #[test]
    fn is_in_content_column_files_collapsed_covers_whole_zone() {
        let state = ShellState {
            dims: PanelDims {
                files_tree_collapsed: true,
                ..PanelDims::default()
            },
            ..test_state()
        };
        // left_zone 内、原列表列所占的 x(在 split 比例内)现在也应命中 Files 预览列。
        let x_in_former_list = byteui::theme::geometry::icon_rail_width() + 40.0;
        assert_eq!(
            is_in_content_column(x_in_former_list, 1440.0, &state),
            Some(PanelKind::Files)
        );
        // 超出左区宽的部分不算。
        let far_right =
            byteui::theme::geometry::icon_rail_width() + left_zone_width(1440.0, &state) + 100.0;
        assert!(is_in_content_column(far_right, 1440.0, &state).is_none());
    }

    fn git_log_test_state() -> ShellState {
        ShellState {
            left_view: PanelKind::GitLog,
            ..test_state()
        }
    }

    /// diff pane 的横向起点应落在"内容列"(git_log 右侧那一列)内:起点大于
    /// 面板区内扣掉左列 + 分隔线之后的位置,宽度为正且小于面板区宽。
    #[test]
    fn git_log_diff_pane_is_in_right_column() {
        let state = git_log_test_state();
        let (x, y, w, h) = git_log_diff_pane_bounds_for(Side::Left, 1440.0, 900.0, &state);
        let p = theme::region::project_pane();
        let zone = theme::region::left_zone();
        let m = zone.margin;
        let pad = zone.padding.left;
        let left_w = left_zone_width(1440.0, &state);
        let zone_inner_w = left_w - m.left - m.right - pad * 2.0;
        let pair_w = pair_content_width(zone_inner_w);
        let cols = pair_columns(pair_w, state.dims.git_log_split, false);
        // x = 图标栏 + margin.left + 区 padding + 内容列 padding.left + content_x
        let expected_x = byteui::theme::geometry::icon_rail_width()
            + m.left
            + pad
            + p.padding.left
            + cols.content_x;
        assert!((x - expected_x).abs() < 0.5, "x={x} expected≈{expected_x}");
        // 宽度 = 内容列净宽(扣掉左右内边距)——否则 webview 右缘越界。
        assert!(
            (w - (cols.content_w - p.padding.left - p.padding.right)).abs() < 0.5,
            "w={w} expected≈{}",
            cols.content_w - p.padding.left - p.padding.right
        );
        assert!(w > 100.0 && w < zone_inner_w, "w={w}");
        assert!(h > 0.0 && y + h < 900.0, "y={y} h={h}");
    }

    /// 纵向:diff pane 的顶应当在文件列表(上 portion)与横向分割线之下——即
    /// 至少低于 body 顶 + 头部高度。且下 portion 越小,起点越高。
    #[test]
    fn git_log_diff_pane_starts_below_header_and_tracks_split() {
        let state = git_log_test_state();
        let (_, y_default, _, h_default) =
            git_log_diff_pane_bounds_for(Side::Left, 1440.0, 900.0, &state);
        let top = byteui::theme::geometry::top_bar_height()
            + theme::region::left_zone().margin.top
            + theme::region::project_pane().padding.top;
        assert!(
            y_default > top + theme::geometry::git_log_diff_header_h_px(),
            "diff 顶应在头部之下: y={y_default}"
        );
        let more_diff = ShellState {
            dims: PanelDims {
                git_log_file_diff_split: 0.2,
                ..PanelDims::default()
            },
            ..git_log_test_state()
        };
        let (_, y_more, _, h_more) =
            git_log_diff_pane_bounds_for(Side::Left, 1440.0, 900.0, &more_diff);
        assert!(
            y_more <= y_default && h_more >= h_default,
            "下 portion 给得更大时 diff 应更高: y={y_more} h={h_more} vs y={y_default} h={h_default}"
        );
    }

    #[test]
    fn git_log_diff_pane_zero_when_not_git_log_or_collapsed() {
        let files = test_state();
        assert_eq!(
            git_log_diff_pane_bounds_for(Side::Left, 1440.0, 900.0, &files),
            (0.0, 0.0, 0.0, 0.0)
        );
        let collapsed = ShellState {
            left_collapsed: true,
            ..git_log_test_state()
        };
        assert_eq!(
            git_log_diff_pane_bounds_for(Side::Left, 1440.0, 900.0, &collapsed),
            (0.0, 0.0, 0.0, 0.0)
        );
    }

    /// GitLog 镜像(挪到右栏)时 diff pane 的横向起点应与左栏同款公式
    /// (内容列在 pair 里的位置随镜像翻转),右缘同样停在区右边界内缩处。
    #[test]
    fn git_log_diff_pane_mirrored_uses_content_column() {
        let state = ShellState {
            right_view: PanelKind::GitLog,
            left_view: PanelKind::Files,
            ..test_state()
        };
        let (x, _y, w, _h) = git_log_diff_pane_bounds_for(Side::Right, 1440.0, 900.0, &state);
        let m = theme::region::right_zone().margin;
        let pad = theme::region::right_zone().padding.left;
        let right_raw = right_zone_width(1440.0, &state);
        let (zone_x0, _) = pair_x0_and_width(Side::Right, 1440.0, &state);
        let p = theme::region::project_pane();
        let pair_w = pair_content_width(right_raw - m.left - m.right - pad * 2.0);
        let mirrored =
            state.layout.rail_layout.side_of(PanelKind::GitLog) != PanelKind::GitLog.default_side();
        let cols = pair_columns(pair_w, state.dims.git_log_split, mirrored);
        let expected_x = zone_x0 + m.left + pad + p.padding.left + cols.content_x;
        assert!((x - expected_x).abs() < 0.5, "x={x} expected≈{expected_x}");
        // 右缘 = 区右边界内缩「区 padding + 内容列右 padding」。
        assert!(
            (x + w - (zone_x0 + right_raw - m.right - pad - p.padding.right)).abs() < 0.5,
            "镜像态 diff 右缘越界: x+w={} 期望={}",
            x + w,
            zone_x0 + right_raw - m.right - pad - p.padding.right
        );
        assert!(w > 100.0, "w={w}");
    }

    /// 回归护栏(2026-09-30「git log diff 窗口溢出」):直角原生 webview 恒
    /// 盖在 iced 之上,必须落在面板实际渲染的 diff 盒子之内——分栏态右缘
    /// 内缩「区 padding + 内容列右 padding」、底边不进区底内边距;放大态整
    /// 块落在金色描边盒之内(右缘内缩内容列右 padding、底边内缩 body 下
    /// padding),不顶到金框圆角。
    #[test]
    fn git_log_diff_pane_clears_zone_edges_and_frame() {
        // 分栏态(左栏)。
        let state = git_log_test_state();
        let (x, y, w, h) = git_log_diff_pane_bounds_for(Side::Left, 1440.0, 900.0, &state);
        let zone = theme::region::left_zone();
        let m = zone.margin;
        let pad = zone.padding.left;
        let p = theme::region::project_pane();
        let zone_x0 = byteui::theme::geometry::icon_rail_width();
        let zone_right = zone_x0 + left_zone_width(1440.0, &state);
        assert!(
            (x + w - (zone_right - m.right - pad - p.padding.right)).abs() < 0.5,
            "分栏态 diff 右缘应内缩于区右边界: x+w={} 期望={}",
            x + w,
            zone_right - m.right - pad - p.padding.right
        );
        let zone_bottom = 900.0 - byteui::theme::geometry::footbar_height() - m.bottom;
        assert!(
            y + h <= zone_bottom - pad + 0.01,
            "分栏态 diff 底边应在区内边距之上: {} vs {}",
            y + h,
            zone_bottom - pad
        );

        // 放大态(左放大):整矩形落在金框内。
        let maxed = ShellState {
            maximized: Some(MaximizedPane::Left),
            ..git_log_test_state()
        };
        let (x, y, w, h) = git_log_diff_pane_bounds_for(Side::Left, 1440.0, 900.0, &maxed);
        let (x0, avail_w) = maximized_box_x_range(1440.0);
        let box_bottom = byteui::theme::geometry::top_bar_height()
            + byteui::theme::geometry::maximize_overlay_padding()
            + maximized_box_height(900.0);
        assert!(
            (x + w - (x0 + avail_w - p.padding.right)).abs() < 0.5,
            "放大态 diff 右缘应内缩于金框: x+w={} 期望={}",
            x + w,
            x0 + avail_w - p.padding.right
        );
        assert!(
            y + h <= box_bottom - p.padding.bottom + 0.01,
            "放大态 diff 底边应内缩于金框: {} vs {}",
            y + h,
            box_bottom - p.padding.bottom
        );
        assert!(w > 100.0 && h > 0.0, "放大态矩形不应为空: w={w} h={h}");
    }

    #[test]
    fn usage_content_zero_when_content_not_desired() {
        let state = ShellState {
            left_view: PanelKind::Usage,
            ..test_state()
        };
        let (_, _, w, h) =
            usage_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, false, true);
        assert_eq!((w, h), (0.0, 0.0));
    }

    #[test]
    fn usage_content_zero_when_side_collapsed() {
        let state = ShellState {
            left_view: PanelKind::Usage,
            left_collapsed: true,
            ..test_state()
        };
        let (_, _, w, h) =
            usage_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true, true);
        assert_eq!((w, h), (0.0, 0.0));
    }

    #[test]
    fn usage_content_zero_when_panel_kind_is_not_usage() {
        let state = test_state(); // left_view: PanelKind::Files
        let (_, _, w, h) =
            usage_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true, true);
        assert_eq!((w, h), (0.0, 0.0));
    }

    #[test]
    fn usage_content_full_zone_width_when_list_not_visible() {
        let state = ShellState {
            left_view: PanelKind::Usage,
            ..test_state()
        };
        let (_, _, w_split, _) =
            usage_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true, true);
        let (_, _, w_full, _) =
            usage_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true, false);
        assert!(
            w_full > w_split,
            "无筛选栏时内容应独占整条配对宽,比分栏时更宽:{w_full} vs {w_split}"
        );
    }

    /// 分栏态 webview 是直角子视图:左右要让出区内边距、底部要让出圆角半径,
    /// 否则会盖住区外框并让直角戳出面板底部圆角(2026-09-30 用量面板溢出)。
    #[test]
    fn usage_content_inset_clears_zone_padding_and_bottom_corners() {
        let state = ShellState {
            left_view: PanelKind::Usage,
            ..test_state()
        };
        let (x, y, w, h) =
            usage_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true, false);
        let zone = theme::region::left_zone();
        let m = zone.margin;
        let pad = zone.padding.left;
        let r = zone.border.unwrap().radius.bottom_left - zone.padding.bottom;
        let zone_x0 = byteui::theme::geometry::icon_rail_width();
        assert!((x - (zone_x0 + m.left + pad)).abs() < 0.01);
        assert!((x + w - (zone_x0 + left_zone_width(1600.0, &state) - m.right - pad)).abs() < 0.01);
        let zone_bottom = 900.0 - byteui::theme::geometry::footbar_height() - m.bottom;
        assert!(
            y + h <= zone_bottom - pad - r + 0.01,
            "底边应停在圆弧起点之上:{} vs {}",
            y + h,
            zone_bottom - pad - r
        );
    }

    #[test]
    fn usage_content_y_starts_below_chrome_top() {
        let state = ShellState {
            left_view: PanelKind::Usage,
            ..test_state()
        };
        let (_, y, _, _) =
            usage_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true, true);
        let top_of_zone =
            byteui::theme::geometry::top_bar_height() + theme::region::left_zone().margin.top;
        assert!((y - top_of_zone - theme::geometry::usage_content_chrome_top_px()).abs() < 1.0);
    }

    /// 放大态下,内容矩形四边必须离 `maximize_overlay` 描边盒(圆角 10)至少
    /// 8px,不能贴到盒子的直角坐标——贴边会让内容矩形的角戳出圆弧之外
    /// (`left_zone`/`right_zone` 的 margin 部分边为 0,是分栏态"贴边不描边"
    /// 的设计,不能直接挪来当放大态的圆角内缩用)。左右两侧各测一遍,因为
    /// 两侧 zone margin 恰好在不同边为 0,回归时任一侧漏改都测得出来。
    #[test]
    fn usage_content_maximized_stays_clear_of_overlay_corners() {
        const INSET: f32 = 8.0;
        let window_w = 1600.0;
        let window_h = 900.0;
        for (side, maximized, panel_field) in [
            (Side::Left, MaximizedPane::Left, "left"),
            (Side::Right, MaximizedPane::Right, "right"),
        ] {
            let state = ShellState {
                left_view: if panel_field == "left" {
                    PanelKind::Usage
                } else {
                    PanelKind::Files
                },
                right_view: if panel_field == "right" {
                    PanelKind::Usage
                } else {
                    PanelKind::Files
                },
                maximized: Some(maximized),
                ..test_state()
            };
            let (x, y, w, h) =
                usage_content_pane_bounds_for(side, window_w, window_h, &state, true, false);
            assert!(w > 0.0 && h > 0.0, "{panel_field}: 内容矩形不应为空");
            let (x0, avail_w) = maximized_box_x_range(window_w);
            // 与 `usage_content_pane_bounds_for` 内部同一份公式反推:`compute`
            // 只是把 `iny`/`inh` 拆成 `chrome_top` 前后两段,`y+h == iny+inh`
            // 恒成立,与 `list_visible`/`pair_columns` 无关,可以直接核对。
            let expected_bottom = byteui::theme::geometry::top_bar_height()
                + maximized_box_height(window_h)
                - byteui::theme::geometry::status_bar_height()
                - INSET;
            assert!(
                (x - (x0 + INSET)).abs() < 0.1,
                "{panel_field}: 左边未离描边盒直角 {INSET}px,x={x} x0={x0}"
            );
            assert!(
                (x + w - (x0 + avail_w - INSET)).abs() < 0.1,
                "{panel_field}: 右边未离描边盒直角 {INSET}px,x+w={} 期望={}",
                x + w,
                x0 + avail_w - INSET
            );
            assert!(
                (y + h - expected_bottom).abs() < 0.1,
                "{panel_field}: 底边未离描边盒直角 {INSET}px,y+h={} 期望={}",
                y + h,
                expected_bottom
            );
        }
    }

    #[test]
    fn codehealth_content_zero_when_not_desired() {
        let state = ShellState {
            left_view: PanelKind::CodeHealth,
            ..test_state()
        };
        let (_, _, w, h) =
            codehealth_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, false);
        assert_eq!((w, h), (0.0, 0.0));
    }

    #[test]
    fn codehealth_content_zero_when_side_collapsed() {
        let state = ShellState {
            left_view: PanelKind::CodeHealth,
            left_collapsed: true,
            ..test_state()
        };
        let (_, _, w, h) =
            codehealth_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true);
        assert_eq!((w, h), (0.0, 0.0));
    }

    #[test]
    fn codehealth_content_zero_when_panel_kind_is_not_codehealth() {
        let state = test_state(); // left_view: PanelKind::Files
        let (_, _, w, h) =
            codehealth_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true);
        assert_eq!((w, h), (0.0, 0.0));
    }

    /// 内容 | 分隔线 | 分类导航 两栏恒存在,所以 webview 宽度必须严格小于整区宽度。
    #[test]
    fn codehealth_content_is_narrower_than_zone_and_follows_split() {
        let state = ShellState {
            left_view: PanelKind::CodeHealth,
            ..test_state()
        };
        let (_, _, w, h) =
            codehealth_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true);
        assert!(w > 100.0 && h > 100.0, "w={w} h={h}");
        let mut wider_list = state.clone();
        wider_list.dims.codehealth_split = (state.dims.codehealth_split + 0.2).min(0.9);
        let (_, _, w2, _) =
            codehealth_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &wider_list, true);
        assert!(w2 != w, "拖动分栏后宽度应变化: {w} vs {w2}");
    }

    /// 本面板内容列顶部没有原生面板头(分类导航那一列才有),但直角的 webview
    /// 仍需让出「内边距 + 圆角半径」,不戳出面板顶部圆角——y 比区顶低这段。
    #[test]
    fn codehealth_content_y_starts_below_zone_top_by_corner_inset() {
        let state = ShellState {
            left_view: PanelKind::CodeHealth,
            ..test_state()
        };
        let (_, y, _, _) =
            codehealth_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true);
        let zone = theme::region::left_zone();
        let pad = zone.padding.left;
        let corner_r = zone
            .border
            .map(|b| (b.radius.bottom_left - zone.padding.bottom).max(0.0))
            .unwrap_or(0.0);
        let zone_top = byteui::theme::geometry::top_bar_height() + zone.margin.top;
        let expected = zone_top + pad + corner_r;
        assert!((y - expected).abs() < 1.0, "y={y} expected={expected}");
    }

    #[test]
    fn codehealth_content_maximized_stays_inside_box() {
        let state = ShellState {
            left_view: PanelKind::CodeHealth,
            maximized: Some(MaximizedPane::Left),
            ..test_state()
        };
        let (x, y, w, h) =
            codehealth_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true);
        assert!(w > 100.0 && h > 100.0, "w={w} h={h}");
        let (x0, avail_w) = maximized_box_x_range(1600.0);
        assert!(x >= x0 && x + w <= x0 + avail_w, "x={x} w={w}");
        assert!(y + h <= maximized_box_height(900.0) + 200.0);
    }

    #[test]
    fn todo_content_bottom_clears_footbar_by_corner_inset_only() {
        // 网页视图底边到窗口底栏只留区内缩(内边距 + 圆角余量 = 8),
        // 扣减要用窗口底栏 `footbar_height`,不是面板内的 `status_bar_height`。
        let state = ShellState {
            left_view: PanelKind::Todo,
            ..test_state()
        };
        let (_, y, _, h) = todo_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true);
        let gap = 900.0 - byteui::theme::geometry::footbar_height() - (y + h);
        assert!((gap - 8.0).abs() < 0.01, "gap={gap}");
    }

    #[test]
    fn todo_content_zero_when_not_desired() {
        let state = ShellState {
            left_view: PanelKind::Todo,
            ..test_state()
        };
        let (_, _, w, h) = todo_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, false);
        assert_eq!((w, h), (0.0, 0.0));
    }

    #[test]
    fn todo_content_zero_when_side_collapsed() {
        let state = ShellState {
            left_view: PanelKind::Todo,
            left_collapsed: true,
            ..test_state()
        };
        let (_, _, w, h) = todo_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true);
        assert_eq!((w, h), (0.0, 0.0));
    }

    #[test]
    fn todo_content_zero_when_panel_kind_is_not_todo() {
        let state = test_state(); // left_view: PanelKind::Files
        let (_, _, w, h) = todo_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true);
        assert_eq!((w, h), (0.0, 0.0));
    }

    /// Todo 是"列表在前、内容在后":内容列的起点在分栏线右侧,且随 `todo_split` 变化。
    #[test]
    fn todo_content_is_to_the_right_of_the_list_and_follows_split() {
        let state = ShellState {
            left_view: PanelKind::Todo,
            ..test_state()
        };
        let (x, _, w, h) = todo_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true);
        assert!(w > 100.0 && h > 100.0, "w={w} h={h}");
        let zone_x0 = byteui::theme::geometry::icon_rail_width();
        assert!(
            x > zone_x0 + 50.0,
            "内容列应在列表列右侧: x={x} zone_x0={zone_x0}"
        );
        let mut wider_list = state.clone();
        wider_list.dims.todo_split = (state.dims.todo_split + 0.2).min(0.9);
        let (x2, _, w2, _) =
            todo_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &wider_list, true);
        assert!(
            x2 > x && w2 < w,
            "列表变宽,内容列右移且变窄: {x}->{x2}, {w}->{w2}"
        );
    }

    /// Review Focus 6:列表列收起后内容拿满整个配对宽度。
    #[test]
    fn todo_content_fills_when_list_collapsed() {
        let state = ShellState {
            left_view: PanelKind::Todo,
            ..test_state()
        };
        let (_, _, w, _) = todo_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true);
        let mut collapsed = state.clone();
        collapsed.dims.todo_list_collapsed = true;
        let (_, _, wc, _) =
            todo_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &collapsed, true);
        assert!(wc > w, "收起列表列后内容更宽: {w} -> {wc}");
    }

    /// webview 让出原生 tab 行，自绘顶部边线与原生分割线处于同一位置。
    #[test]
    fn todo_content_y_starts_below_the_native_top_row() {
        let state = ShellState {
            left_view: PanelKind::Todo,
            ..test_state()
        };
        let (_, y, _, _) = todo_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true);
        let zone_top =
            byteui::theme::geometry::top_bar_height() + theme::region::left_zone().margin.top;
        let expected = zone_top + theme::geometry::todo_top_row_inner_h_px();
        assert!((y - expected).abs() < 1.0, "y={y} expected={expected}");
    }

    #[test]
    fn todo_content_maximized_stays_inside_box() {
        let state = ShellState {
            left_view: PanelKind::Todo,
            maximized: Some(MaximizedPane::Left),
            ..test_state()
        };
        let (x, y, w, h) = todo_content_pane_bounds_for(Side::Left, 1600.0, 900.0, &state, true);
        assert!(w > 100.0 && h > 100.0, "w={w} h={h}");
        let (x0, avail_w) = maximized_box_x_range(1600.0);
        assert!(x >= x0 && x + w <= x0 + avail_w, "x={x} w={w}");
        assert!(y + h <= maximized_box_height(900.0) + 200.0);
    }

    #[test]
    fn group_chat_content_zero_when_not_desired() {
        let state = ShellState {
            right_view: PanelKind::GroupChat,
            ..test_state()
        };
        let (_, _, w, h) =
            group_chat_content_pane_bounds_for(Side::Right, 1600.0, 900.0, &state, false, false);
        assert_eq!((w, h), (0.0, 0.0));
    }

    #[test]
    fn group_chat_content_zero_when_side_collapsed() {
        let state = ShellState {
            right_view: PanelKind::GroupChat,
            right_collapsed: true,
            ..test_state()
        };
        let (_, _, w, h) =
            group_chat_content_pane_bounds_for(Side::Right, 1600.0, 900.0, &state, true, false);
        assert_eq!((w, h), (0.0, 0.0));
    }

    #[test]
    fn group_chat_content_zero_when_panel_kind_is_not_group_chat() {
        let state = test_state();
        let (_, _, w, h) =
            group_chat_content_pane_bounds_for(Side::Right, 1600.0, 900.0, &state, true, false);
        assert_eq!((w, h), (0.0, 0.0));
    }

    /// 群列表收起时聊天详情独占整条配对宽:与"用量面板无筛选栏时内容独占整宽"
    /// 同一个分支,横向位置与宽度必须一致(用量面板顶部多一个原生头所以 y/h
    /// 不同,只比 x/w)。
    #[test]
    fn group_chat_content_fills_the_whole_zone_width_like_usage_without_list() {
        let gc = ShellState {
            right_view: PanelKind::GroupChat,
            ..test_state()
        };
        let us = ShellState {
            right_view: PanelKind::Usage,
            ..test_state()
        };
        let (gx, _, gw, gh) =
            group_chat_content_pane_bounds_for(Side::Right, 1600.0, 900.0, &gc, true, false);
        let (ux, _, uw, _) =
            usage_content_pane_bounds_for(Side::Right, 1600.0, 900.0, &us, true, false);
        assert!(gw > 100.0 && gh > 100.0, "w={gw} h={gh}");
        assert!(
            (gx - ux).abs() < 0.1 && (gw - uw).abs() < 0.1,
            "gx={gx} gw={gw} ux={ux} uw={uw}"
        );
    }

    /// 群列表可见时详情列窄于整条配对宽(与 Usage 有筛选栏时的分栏同构)。
    #[test]
    fn group_chat_content_narrower_than_zone_when_list_visible() {
        let gc = ShellState {
            right_view: PanelKind::GroupChat,
            ..test_state()
        };
        let (_, _, full_w, _) =
            group_chat_content_pane_bounds_for(Side::Right, 1600.0, 900.0, &gc, true, false);
        let (_, _, split_w, _) =
            group_chat_content_pane_bounds_for(Side::Right, 1600.0, 900.0, &gc, true, true);
        assert!(
            full_w > 100.0 && split_w > 100.0,
            "full={full_w} split={split_w}"
        );
        assert!(
            split_w < full_w,
            "群列表可见时详情应更窄 full={full_w} split={split_w}"
        );
    }

    /// 群聊详情列顶部也没有原生面板头,直角 webview 同样要让出「内边距 +
    /// 圆角半径」,不戳出面板顶部圆角——y 比区顶低这段。
    #[test]
    fn group_chat_content_y_starts_below_zone_top_by_corner_inset() {
        let state = ShellState {
            right_view: PanelKind::GroupChat,
            ..test_state()
        };
        let (_, y, _, _) =
            group_chat_content_pane_bounds_for(Side::Right, 1600.0, 900.0, &state, true, false);
        let zone = theme::region::right_zone();
        let pad = zone.padding.left;
        let corner_r = zone
            .border
            .map(|b| (b.radius.bottom_left - zone.padding.bottom).max(0.0))
            .unwrap_or(0.0);
        let zone_top = byteui::theme::geometry::top_bar_height() + zone.margin.top;
        let expected = zone_top + pad + corner_r;
        assert!((y - expected).abs() < 1.0, "y={y} expected={expected}");
    }

    #[test]
    fn group_chat_content_maximized_stays_inside_box() {
        let state = ShellState {
            right_view: PanelKind::GroupChat,
            maximized: Some(MaximizedPane::Right),
            ..test_state()
        };
        let (x, y, w, h) =
            group_chat_content_pane_bounds_for(Side::Right, 1600.0, 900.0, &state, true, false);
        assert!(w > 100.0 && h > 100.0, "w={w} h={h}");
        let (x0, avail_w) = maximized_box_x_range(1600.0);
        assert!(x >= x0 && x + w <= x0 + avail_w, "x={x} w={w}");
        assert!(y + h <= maximized_box_height(900.0) + 200.0);
    }

    /// 页内查找条打开时,浏览器网页整体下移、变矮同样的高度(`browser_find_extra_px`),左右不变;
    /// 没打开(0)时与原来逐值相等。
    #[test]
    fn the_find_bar_pushes_the_browser_page_down_by_its_extra_height() {
        for side in [Side::Left, Side::Right] {
            let base = ShellState {
                left_view: PanelKind::Web,
                right_view: PanelKind::Web,
                ..test_state()
            };
            let with_find = ShellState {
                browser_find_extra_px: 31.0,
                ..base.clone()
            };
            let (x0, y0, w0, h0) = content_pane_bounds_for(side, 1600.0, 900.0, &base);
            let (x1, y1, w1, h1) = content_pane_bounds_for(side, 1600.0, 900.0, &with_find);
            assert_eq!((x1, w1), (x0, w0), "左右不变");
            assert_eq!(y1, y0 + 31.0);
            assert_eq!(h1, h0 - 31.0);
        }
    }

    /// 浏览器 webview 让位给页签栏 + 地址栏的高度,在几何这一侧只能来自 `browser_chrome_top_px()`:
    /// 读生产源码,钉住 `PanelKind::Web` 分支用它定 `y` 与 `h`,且没有手写的像素常数。
    /// **只证明几何侧不自己算一份**;视图实际排出来的高度(页签栏 + 分割线 + 地址栏 + 间距 + 内边距)
    /// 是否等于这个数,没有无头渲染器能量,靠人工验收(验收清单 H 区「webview 顶边紧贴地址栏下沿」)。
    #[test]
    fn browser_geometry_takes_its_inset_only_from_browser_chrome_top_px() {
        let src = include_str!("webview_geometry.rs");
        let prod = &src[..src.find("#[cfg(test)]").unwrap()];
        let arm = prod
            .split("PanelKind::Web =>")
            .nth(1)
            .and_then(|rest| rest.split("// 应用面板").next())
            .expect("PanelKind::Web 分支在生产源码里");
        assert_eq!(
            arm.matches("byteui::theme::geometry::browser_chrome_top_px()")
                .count(),
            2,
            "y 与 h 都要读 browser_chrome_top_px():{arm}"
        );
        assert!(
            !arm.contains("preview_chrome_top_px"),
            "浏览器不得读预览的 chrome 高度"
        );
    }
}
