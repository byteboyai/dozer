//! 文件树几何推导:`tree_row_h`(单行高度)、`tree_chrome_top_px`/
//! `tree_chrome_bottom_px`(Scrollable 视口上下的 chrome 高度),供
//! `extensions/files.rs` 的外部拖拽命中测试把窗口 Y 坐标换算成"可见行
//! 序号"。
//!
//! 其余几何 token(图标栏宽、窗口尺寸下限、右键菜单尺寸等)已迁移到
//! `byteui::theme::geometry`——这里只剩这 3 个函数,因为它们依赖
//! `region`/`terminal_font`/`workspace::tree_row_font_size` 这些未迁移
//! 或 app 专属的模块,不能搬进不依赖 `dozer-app` 的 `byteui`。不解析
//! 任何 JSON,纯由其它 token 组合推导。

/// 文件树目录行的高度（逻辑像素）：行内文字按 `tree_row_font_size` ×
/// `line_height_factor` 定高，行按钮无纵向内边距，高度即行文字高度。
/// 外部拖拽命中测试用它与行间距把窗口 Y 换算成"可见行序号"，两处必须同源
/// （渲染侧在 `files::view` 的行 `line`，间距侧是 `project_pane` 的
/// `gap`），否则命中会对不上眼睛看到的行。
pub fn tree_row_h() -> f32 {
    crate::workspace::tree_row_font_size() * crate::theme::terminal_font::line_height_factor()
}

/// 文件树 Scrollable 之上（容器上内边距 + 面板头 + 搜索/工具栏 + 根目录头部 +
/// 三段行间距）的 chrome 高度（逻辑像素），已含全局 scale。`left_files_tree_bounds`
/// 用它与 `content_pane_bounds` 同源的谱系换算树视口的纵向起点；同样地，
/// 它底下（git 脚注栏 + 行间距 + 容器下内边距）由 `tree_chrome_bottom_px` 承担。
///
/// 这里**复刻** `files::view` 的固定堆栈，不另起字面量——内里每一项都取自
/// 渲染侧同一 token，改一处自动同步。行文字用 `LineHeight::Normal` 的高度
/// 按字号 × 1.2 近似（iced 默认行高），与实际测量的偏差至多几个逻辑像素，
/// 落在行间死区内，不影响相邻行判定。
pub fn tree_chrome_top_px() -> f32 {
    let region = crate::theme::region::project_pane();
    let row = byteui::theme::icon_size::row();
    // 面板头：`column![head_row, 分割线].spacing(8)`，高度 = max(图标, 标题文字) + 8 + 1。
    let head_row_h = row.max(byteui::theme::font::subtitle() as f32 * 1.2);
    let head_h = head_row_h + 8.0 + 1.0;
    // 搜索/工具栏行以 `.padding([6,0])` 包一行元素；搜索框高度（body 文字×1.2
    // + `[6,8]` 内边距 + 1px 边框）通常高于两侧 box 按钮（`row()+12`），取大者。
    let search_h = byteui::theme::font::body() as f32 * 1.2 + 12.0 + 2.0;
    let box_h = row + 12.0;
    let header_h = search_h.max(box_h) + 12.0;
    // 根目录头部行（图标 + 名称，`header` 列里紧跟在搜索/工具栏行下面，自身
    // 无内边距）：高度取图标行高与文字行高的较大者。根目录本身也是合法拖拽
    // 落点（`files::view` 的 `root_header`），这一行漏算会让 `left_files_tree_
    // bounds_for` 算出的视口顶端偏高、命中测试整体偏移一行——外部拖拽悬停
    // 时高亮的目录会比光标实际位置低一截（2026-09 用户实测反馈"鼠标比选中
    // 目录高一点"）。
    let root_header_h = row.max(byteui::theme::font::body() as f32 * 1.2);
    region.padding.top + head_h + region.gap + header_h + region.gap + root_header_h + region.gap
}

/// 文件树 Scrollable 之下（git 脚注栏 + 一段行间距 + 容器下内边距）的 chrome
/// 高度（逻辑像素），已含全局 scale。`left_files_tree_bounds` 用它算视口下缘。
pub fn tree_chrome_bottom_px() -> f32 {
    let region = crate::theme::region::project_pane();
    // git 脚注栏：分割线 1 + 行内间距 4 + 一行内容（内容高度取分支切换按钮
    // 的 `row()+12`，与工具栏 box 按钮同高）+ 容器 `[6,8]` 内边距。
    let footer_bar_h = 1.0 + 4.0 + (byteui::theme::icon_size::row() + 12.0) + 12.0;
    region.padding.bottom + region.gap + footer_bar_h
}

/// Git Log 面板右下 diff pane 之上那段固定头部（分类筛选 tab 栏 + 1px
/// 分割线）的高度（逻辑像素），已含全局 scale。`git_log.rs::view` 的
/// `right` 列是 `column![header, 文件列表(上 portion), 横向分割线, diff(下
/// portion)]`，`FillPortion` 在扣掉这个固定头部与横向分割线之后才按权重分
/// 剩余高度——外部算 diff pane 矩形时必须先把这段固定高度减掉，否则端口
/// 会比实际渲染的 diff 内容区高出/低了一整个头部。
///
/// 头部是 `container(column![tab 栏, 1px].spacing(6)).padding([4,8])`，tab
/// 栏高度见 `git_log_filter_tab_h_px`。这里**复刻** `git_log.rs` 那段堆栈，
/// 不另起字面量。
pub fn git_log_diff_header_h_px() -> f32 {
    git_log_filter_tab_h_px() + 6.0 + 1.0 + 4.0 + 4.0
}

/// 文件列表上方「分类筛选 tab」一行的高度（逻辑像素），已含全局 scale。
///
/// tab 复用文件预览等面板页签的 `tab_label` + `tab_container_style`，并显式
/// 钉 `tab_button_size()` 高（`panel_tab` 里这个高度由行内的 × 关闭按钮自然
/// 撑出，筛选 chip 没有关闭按钮，靠 `.height(Fixed)` 补齐——两侧逐像素同高，
/// 文字均垂直居中）。
pub fn git_log_filter_tab_h_px() -> f32 {
    byteui::theme::geometry::tab_button_size()
}

/// 用量面板内容侧 webview 之上、面板头(图标+"用量"标题+收起按钮,继续
/// 原生 iced 渲染)占用的固定高度(逻辑像素),已含全局 scale。
/// `usage_content_pane_bounds_for` 用它算 webview 矩形的纵向起点——
/// webview 只覆盖头部**以下**的内容区,不能把头部也盖住。
///
/// 复刻 `chrome/homespace.rs::home_panel_head_with_actions` 的固定堆栈
/// （`column![head_row(固定高 tab_button_size()), 1px 分割线].spacing(4)`）
/// 加 `content_pane` 外层 `column![head].spacing(12).padding(14)` 的
/// `padding.top` 与到内容区的设计留白,不另起字面量。
pub fn usage_content_chrome_top_px() -> f32 {
    let head_h = byteui::theme::geometry::tab_button_size() + 4.0 + 1.0;
    14.0 + head_h + 12.0
}

/// Todo 右栏顶部原生 tab 行(「列表视图 / 看板视图」+「收起」按钮)本身的固定
/// 高度(逻辑像素,已含全局 scale)。渲染侧 `todo::view` 把 tab 行钉成这个高度
/// (tab 按钮同样钉 `tab_button_size()` 高),不靠内容自然撑高——几何侧才能
/// 精确地给 webview 让出这段。
pub fn todo_top_row_inner_h_px() -> f32 {
    dozer_panel_todo::adapter::top_row_inner_h_px()
}

/// tab 行 + 其下 1px 分割线(`byteui::layout::divider::horizontal`)的总高。
/// 列表 webview 的 border-top 与分割线重叠，顶部只让出 tab 行；看板使用原生线。
pub fn todo_top_row_h_px() -> f32 {
    todo_top_row_inner_h_px() + 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 评审关注点 4:原生 webview 让位的高度与库里视图用的是同一个数。
    #[test]
    fn todo_top_row_height_is_the_librarys() {
        assert_eq!(
            todo_top_row_inner_h_px(),
            dozer_panel_todo::adapter::top_row_inner_h_px()
        );
        assert_eq!(
            todo_top_row_h_px(),
            dozer_panel_todo::adapter::top_row_inner_h_px() + 1.0
        );
    }

    /// 文件树几何随 token 变化时同步折算（基准 scale=1 的字面量）。若
    /// 渲染侧 `files::view` 的固定堆栈高度改动，这里也要跟着改——两侧是
    /// 同一真相，漂移会让外部拖拽命中错行。
    #[test]
    fn tree_geometry_matches_composition() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        assert!(near(tree_row_h(), 16.8)); // 14 × 1.2
        // tree_chrome_top = pad8 + (max(14,15*1.2)+9) + gap2 + (max(14*1.2+12+2, 26)+12) + gap2
        //                 + max(14,14*1.2) + gap2
        //                = 8 + (18.0+9) + 2 + (30.8+12) + 2 + 16.8 + 2 = 100.6
        // 字号基准抬到 14px(subtitle 15/body 14)后,head_h 与 header_h 各 +1.8/+1.2。
        // 根目录头部行(root_header,可作拖拽落点)补入后新增 gap2+16.8。
        assert!(near(
            tree_chrome_top_px(),
            8.0 + 27.0 + 2.0 + 42.8 + 2.0 + 16.8 + 2.0
        ));
        // tree_chrome_bottom = pad8 + gap2 + footer(1+4+(14+12)+12) = 8+2+43
        assert!(near(tree_chrome_bottom_px(), 8.0 + 2.0 + 43.0));
    }

    /// Git Log diff 头部高度随 caption 字号 + 固定 chrome 同步折算
    /// （基准 scale=1:tab 行 = tab_button_size() 32，加间距 6 + 分割线 1 +
    /// 内边距 8）。
    #[test]
    fn git_log_diff_header_matches_composition() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        assert!(near(
            git_log_filter_tab_h_px(),
            byteui::theme::geometry::tab_button_size()
        ));
        assert!(near(
            git_log_diff_header_h_px(),
            byteui::theme::geometry::tab_button_size() + 6.0 + 1.0 + 4.0 + 4.0
        ));
    }

    #[test]
    fn usage_content_chrome_top_matches_composition() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        // 14(column padding.top) + tab_button_size()(head_row 固定高) +
        // 4.0(head 内部 spacing) + 1.0(head 内部 1px 分割线) +
        // 12.0(标题到内容区的设计留白,对应 column 原 `.spacing(12)`)。
        assert!(near(
            usage_content_chrome_top_px(),
            14.0 + byteui::theme::geometry::tab_button_size() + 4.0 + 1.0 + 12.0
        ));
    }

    /// Todo 右栏 tab 行 + 分割线的总高:渲染侧(`todo::view`)固定 tab 行高、
    /// 几何侧(`todo_content_pane_bounds_for`)据此给 webview 让出头部。两侧
    /// 同一真相,漂移会让 webview 盖住 tab 行或留空。
    #[test]
    fn todo_top_row_is_tab_height_plus_padding_plus_divider() {
        let inner = todo_top_row_inner_h_px();
        // 8(上留白) + 页签高 + 4(到分割线):分割线与 Agent PTY 面板齐平。
        let scale = byteui::theme::icon_size::scale();
        assert_eq!(
            inner,
            byteui::theme::geometry::tab_button_size() + 12.0 * scale
        );
        assert_eq!(todo_top_row_h_px(), inner + 1.0);
    }
}
