//! 主窗口 `RedrawRequested` 一帧的绘制与交互收尾,从 `window_event` 的大
//! `match` 里整段拆出(原分支约 780 行)。只搬运代码,语句顺序不变。
//!
//! `window_event` 在进入大块借用之前先调用 [`Runner::redraw_frame`],随后
//! 仍走原有的"转 iced 事件 → 派发消息 → 收口"尾部,所以本函数里没有提前
//! `return` 以外的控制流,也不下沉任何 `sync_*` 收口。

use super::*;

impl Runner {
    pub(super) fn redraw_frame(&mut self) {
        let Self::Ready {
            window,
            device,
            queue,
            surface,
            format,
            renderer,
            app,
            viewport,
            cursor,
            webview_rects,
            clipboard,
            cache,
            resized,
            widget_redraw_at,
            ..
        } = self
        else {
            return;
        };

        // IME 候选窗定位 + 组字预览浮层的绘制,挪到本帧
        // `interface.update()`(下面)产出最新 `InputMethod`
        // 之后处理——见该处理块的注释。
        if *resized {
            let size = window.inner_size();

            *viewport = Viewport::with_physical_size(
                Size::new(size.width, size.height),
                window.scale_factor() as f32,
            );

            surface.configure(
                device,
                &wgpu::SurfaceConfiguration {
                    format: *format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    width: size.width,
                    height: size.height,
                    present_mode: wgpu::PresentMode::AutoVsync,
                    alpha_mode: wgpu::CompositeAlphaMode::Auto,
                    view_formats: vec![],
                    desired_maximum_frame_latency: 2,
                },
            );

            *resized = false;
        }

        match surface.get_current_texture() {
            Ok(frame) => {
                let view = frame
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());

                let mut encoder =
                    device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });

                {
                    // Clear the frame to the overall workspace background
                    let _render_pass =
                        crate::event::clear(&view, &mut encoder, theme::region::background());
                }

                // Submit the clear pass
                queue.submit([encoder.finish()]);

                // 同理,消费"项目树行内编辑刚触发、需要程序化聚焦"
                // 一次性位(右键菜单点"重命名"/"新建文件"这类触发
                // 点击落在别的控件上,真 `text_input` 下一帧才出现、
                // 不会自己拿焦点,必须在这里强制 `focus` 一下)。
                let tree_edit_focus_pending = app
                    .active_workspace_mut()
                    .is_some_and(|ws| ws.take_tree_edit_focus_pending());

                // 同理,消费"拖拽移动确认框刚弹出、需要程序化聚焦
                // 新名称输入框"一次性位(拖放/双击落点触发,真
                // `text_input` 下一帧才出现、不会自己拿焦点)。
                let move_focus_pending = app
                    .active_workspace_mut()
                    .is_some_and(|ws| ws.take_move_focus_pending());

                // 同理,消费"Todo 分类树行内改名刚触发、需要程序化
                // 聚焦"一次性位(右键"重命名"/新建后自动进入改名态,
                // 真 `text_input` 下一帧才出现、不会自己拿焦点)。
                let category_edit_focus_pending = app
                    .active_workspace_mut()
                    .is_some_and(|ws| ws.todo.take_category_rename_focus_pending());

                // 同理,消费 项目名称编辑 的一次性聚焦位(触发
                // 点击落在旧的 button/MouseArea 上,真
                // `text_input` 本帧才出现、不会自己拿焦点;验收
                // 意见框常驻可见、点击即原生聚焦,不需要这机制)。
                let name_edit_focus_pending = app
                    .active_workspace_mut()
                    .is_some_and(|ws| ws.take_name_edit_focus_pending());

                // 同理,消费"浏览器地址栏刚获得焦点、需要全选
                // 当前网址"的一次性位(单击即选中整条,见
                // `App::take_addr_select_all_pending`)。
                let addr_select_all_pending = app.take_addr_select_all_pending();
                let addr_caret_end_pending = app.take_addr_caret_end_pending();
                // 同理,消费"⌘F 刚打开浏览器查找条、查找输入框需要拿焦点"的一次性位。
                let browser_find_focus_pending = app.take_browser_find_focus_pending();

                // 同理,右键输入框弹菜单时把焦点移到被右键的输入
                // (右键不聚焦 iced 输入框,菜单复制/粘贴要作用到它,
                // 必须显式 focus;一次性位,消费即复位)。
                let input_menu_focus = app.take_pending_text_input_focus();

                // 同理,消费"新建原生预览编辑器 tab 需要程序化聚焦"
                // 三个一次性位——官方 `text_editor` 的焦点
                // 是真实 iced 焦点树的一部分,构造时拿不到,要等下一帧
                // 用 `operation::focusable::focus` 强制聚焦(同项目树
                // 行内编辑/Todo 内容编辑的既有手法)。
                let preview_editor_focus_id = app.active_workspace_mut().and_then(|ws| {
                    ws.preview
                        .take_pending_editor_focus()
                        .then(|| ws.preview.active_editor_focus_id())
                        .flatten()
                });
                let project_preview_editor_focus_id = app.active_workspace_mut().and_then(|ws| {
                    ws.project_preview
                        .take_pending_editor_focus()
                        .then(|| ws.project_preview.active_editor_focus_id())
                        .flatten()
                });
                // ⌘F 打开 Find 条后把焦点给输入框(一次性位,消费即复
                // 位)。取的是 `find_field_id(kind)` 这个稳定静态 id——它
                // 只出现在有条的那一帧,位与条同帧建立、同帧被这里消费。
                let preview_find_focus_id = app.active_workspace_mut().and_then(|ws| {
                    ws.preview
                        .take_pending_find_focus()
                        .then(|| crate::preview::find_field_id(crate::preview::ViewerPanel::Files))
                });
                let project_preview_find_focus_id = app.active_workspace_mut().and_then(|ws| {
                    ws.project_preview.take_pending_find_focus().then(|| {
                        crate::preview::find_field_id(crate::preview::ViewerPanel::Project)
                    })
                });
                // 查找跳到某个命中后,编辑器需要补聚焦才能画出选区高亮
                // (一次性位,消费即复位;不撵走 Find 输入框的真焦点,
                // 见 `FocusAlso` 文档)。
                let preview_reveal_focus_id = app.active_workspace_mut().and_then(|ws| {
                    ws.preview
                        .take_pending_editor_reveal_focus()
                        .then(|| ws.preview.find_editor_focus_id())
                        .flatten()
                });
                let project_preview_reveal_focus_id = app.active_workspace_mut().and_then(|ws| {
                    ws.project_preview
                        .take_pending_editor_reveal_focus()
                        .then(|| ws.project_preview.find_editor_focus_id())
                        .flatten()
                });
                // 同理,消费"消息驱动把焦点拨离预览编辑器"一次性位
                // (见 `Workspace::blur_preview_editors` 的说明)。
                let editor_unfocus_pending = app
                    .active_workspace_mut()
                    .is_some_and(|ws| ws.take_editor_unfocus_pending());
                // 两个预览面板各自的原生 editor id(若当前 tab 是原生态)——
                // 只有这两个 id 会被下面的 `UnfocusTargets` 摘掉焦点,不会
                // 误伤同一次点击刚刚聚焦的其它 widget(见 `UnfocusTargets` 文档)。
                let editor_unfocus_targets: Vec<iced_winit::core::widget::Id> = app
                    .active_workspace()
                    .map(|ws| {
                        [
                            ws.preview.active_editor_focus_id(),
                            ws.project_preview.active_editor_focus_id(),
                        ]
                        .into_iter()
                        .flatten()
                        .collect()
                    })
                    .unwrap_or_default();

                // 应用日志查看器新内容到达且仍贴底跟随:本帧把滚动钉到底部
                // (一次性位,消费即复位;用户上滚后不再跟随,见 LogsState)。
                let log_scroll_ids = app.take_log_scroll_ids();

                // Draw iced on top
                let mut interface = UserInterface::build(
                    app.view(),
                    viewport.logical_size(),
                    std::mem::take(cache),
                    renderer,
                );

                *widget_redraw_at = None;
                // 绘制帧里控件发出的消息一律不处理,只有尺寸实测例外(传感器
                // 只在这一帧上报,丢了就不会再发)。
                let mut frame_messages = Vec::new();
                let (state, _) = interface.update(
                    &[Event::Window(
                        window::Event::RedrawRequested(Instant::now()),
                    )],
                    *cursor,
                    renderer,
                    clipboard,
                    &mut frame_messages,
                );
                if let user_interface::State::Updated { redraw_request, .. } = &state
                    && crate::platform::redraw_schedule::apply(widget_redraw_at, *redraw_request)
                {
                    window.request_redraw();
                }

                // 项目树行内编辑刚触发时程序化聚焦真正的
                // `text_input`(一次性位,消费即复位)。
                if tree_edit_focus_pending {
                    let mut op = iced_widget::core::widget::operation::focusable::focus::<()>(
                        extensions::files::tree_edit_field_id(),
                    );
                    crate::runtime::run_operate(&mut interface, renderer, &mut op);
                }

                // 拖拽移动确认框刚弹出时程序化聚焦"新名称"输入框
                // (一次性位,消费即复位)。
                if move_focus_pending {
                    let mut op = iced_widget::core::widget::operation::focusable::focus::<()>(
                        extensions::files::move_name_field_id(),
                    );
                    crate::runtime::run_operate(&mut interface, renderer, &mut op);
                }

                // Todo 分类树行内改名刚触发时程序化聚焦真正的
                // `text_input`(一次性位,消费即复位)。
                if category_edit_focus_pending {
                    let mut op = iced_widget::core::widget::operation::focusable::focus::<()>(
                        extensions::todo::category_rename_field_id(),
                    );
                    crate::runtime::run_operate(&mut interface, renderer, &mut op);
                }

                // 项目名称编辑 / 右键搜索弹窗查询框刚触发时程序化聚焦
                // 真正的 `text_input`(一次性位,消费即复位)。
                if name_edit_focus_pending {
                    let mut op = iced_widget::core::widget::operation::focusable::focus::<()>(
                        extensions::project::name_field_id(),
                    );
                    crate::runtime::run_operate(&mut interface, renderer, &mut op);
                }

                // 浏览器地址栏刚获得焦点时,全选当前网址(
                // 单击即选中整条,方便直接覆盖输入)。一次性位,
                // 消费即复位(取位在 `interface` 构建前完成)。
                if addr_select_all_pending {
                    let mut op = iced_widget::core::widget::operation::text_input::select_all::<()>(
                        extensions::browser::addr_field_id(),
                    );
                    crate::runtime::run_operate(&mut interface, renderer, &mut op);
                }
                if addr_caret_end_pending {
                    let mut op =
                        iced_widget::core::widget::operation::text_input::move_cursor_to_end::<()>(
                            extensions::browser::addr_field_id(),
                        );
                    crate::runtime::run_operate(&mut interface, renderer, &mut op);
                }
                // 查找条刚打开:程序化聚焦查找输入框(真 `text_input` 下一帧才出现、不会自己拿焦点)。
                if browser_find_focus_pending {
                    let mut op = iced_widget::core::widget::operation::focusable::focus::<()>(
                        extensions::browser::find_field_id(),
                    );
                    crate::runtime::run_operate(&mut interface, renderer, &mut op);
                }

                // 右键输入框弹菜单后,把焦点移到被右键的输入(
                // 使菜单的复制/粘贴作用于它)。一次性位,消费即复位。
                if let Some(id) = input_menu_focus {
                    let mut op = iced_widget::core::widget::operation::focusable::focus::<()>(id);
                    crate::runtime::run_operate(&mut interface, renderer, &mut op);
                }

                // 新建原生预览编辑器 tab 时程序化聚焦真正的
                // `text_editor`(一次性位,消费即复位)。
                for id in [preview_editor_focus_id, project_preview_editor_focus_id]
                    .into_iter()
                    .flatten()
                {
                    let mut op = iced_widget::core::widget::operation::focusable::focus::<()>(id);
                    crate::runtime::run_operate(&mut interface, renderer, &mut op);
                }

                // ⌘F 打开 Find 条时把焦点程序化拨到输入框(`text_input`,
                // 一次性位如上)。放在上一段编辑器聚焦之后——同帧不会同时
                // 开条又想聚焦编辑器,顺序无冲突。
                for id in [preview_find_focus_id, project_preview_find_focus_id]
                    .into_iter()
                    .flatten()
                {
                    let mut op = iced_widget::core::widget::operation::focusable::focus::<()>(id);
                    crate::runtime::run_operate(&mut interface, renderer, &mut op);
                }

                // 查找跳到某个命中后补聚焦编辑器,让原生 `text_editor`
                // 画出选区高亮——用不 unfocus 别人的 `FocusAlso`(标准
                // `operation::focusable::focus` 会把 Find 输入框刚拿到
                // 的焦点撵掉,见其文档),放在上面 Find 输入框聚焦之后,
                // 确保输入框的真焦点(接收键盘)不被这一步覆盖。
                for id in [preview_reveal_focus_id, project_preview_reveal_focus_id]
                    .into_iter()
                    .flatten()
                {
                    let mut op = crate::runtime::FocusAlso { target: id };
                    crate::runtime::run_operate(&mut interface, renderer, &mut op);
                }

                // 消息驱动(非鼠标点击)把焦点拨离预览编辑器——只摘
                // `editor_unfocus_targets`(两个预览面板各自的原生
                // editor id)自己的焦点,不用无目标版本的
                // `operation::focusable::unfocus()`(那个会把**当前
                // 持有焦点的任意 widget**都摘掉,同一次点击如果恰好
                // 正在把焦点交给别的原生输入框——比如常驻搜索框——
                // 会被这一下连带打掉,见 `UnfocusTargets` 文档)。
                if editor_unfocus_pending && !editor_unfocus_targets.is_empty() {
                    let mut op = crate::runtime::UnfocusTargets {
                        targets: editor_unfocus_targets.clone(),
                    };
                    crate::runtime::run_operate(&mut interface, renderer, &mut op);
                }

                // 应用日志查看器贴底跟随:把每个待滚的滚动区钉到底部
                // (只在有新内容且用户没上滚时才有待滚项,见 `take_log_scroll_ids`)。
                for id in log_scroll_ids {
                    let mut op = iced_widget::core::widget::operation::scrollable::snap_to::<()>(
                        id,
                        iced_widget::core::widget::operation::scrollable::RelativeOffset::END
                            .into(),
                    );
                    crate::runtime::run_operate(&mut interface, renderer, &mut op);
                }

                // Files 搜索框(Stage 2,唯一已迁移到 iced
                // 原生 text_input 的字段)每帧查一遍真实
                // 焦点态——旧版靠 `SearchEditStart` 手动
                // 置位的 bool 已随迁移废弃,main.rs 键盘
                // 路由改成"每帧问 iced 真相"而不是自己维护
                // 一份可能脱节的镜像。切走 Files 左栏时显式
                // 记 false,避免残留上一次的 true(Files 不
                // 可见时 view() 里没有这个 text_input,
                // CaptureSearchFocus 找不到匹配 id,不会自己
                // 覆盖成 false)。只把结果存进局部量,真正写
                // 回 `app` 要等 `interface` 释放对 `app` 的
                // 不可变借用之后(见下方 `into_cache` 之后),
                // 否则这里借用 `app.view()` 建出的 `interface`
                // 还活着,不能同时再可变借用 `app`。
                // Files 面板可以被挪到右栏(`relocate_to_right`),
                // 只查 `left_view` 会在这种布局下让搜索框永远
                // 捕不到真实焦点(2026-09 用户反馈:文件树搜索框
                // 点了也打不进字——鼠标点击本身走 iced 正常
                // widget 树、能拿到真焦点,但这里的每帧焦点捕获
                // 一直没跑,`files_search_focused()` 恒 false,
                // 键盘路由 OR 链永远不放行,字符全被拦下)。
                let files_in_either_view = matches!(app.left_view(), crate::app::PanelKind::Files)
                    || matches!(app.right_view(), crate::app::PanelKind::Files);
                let files_focused = if files_in_either_view {
                    crate::runtime::run_operate(
                        &mut interface,
                        renderer,
                        &mut extensions::files::CaptureSearchFocus,
                    );
                    extensions::files::take_search_focused()
                } else {
                    false
                };

                // 项目树行内编辑框(Stage 5)同款每帧真实焦点查询:
                // 与 Files 搜索框完全同构,同样要两栏都查。
                let tree_edit_focused = if files_in_either_view {
                    crate::runtime::run_operate(
                        &mut interface,
                        renderer,
                        &mut extensions::files::CaptureTreeEditFocus,
                    );
                    extensions::files::take_tree_edit_focused()
                } else {
                    false
                };

                // 原生预览"文件内搜索"(⌘F/⌘R)查询输入框:同款
                // 每帧真实焦点查询。Files/Project 各自的 Find 条
                // 分别渲染在 `PanelKind::Files`/`PanelKind::Project`
                // 对应的预览面板里(`app.rs::panel_body` 的
                // `preview_pane`/`project_preview_pane` 分支),
                // 同样可能被拖到左右任一栏,两侧都要查——同
                // `git_log_search_focused` 的既有处理。两条 Find
                // 条可能同帧都存在,`CaptureFindFocus` 一次遍历按
                // id 分别写回两个面板各自的 static,这里一次取走
                // 两份结果。
                let find_panel_visible = app.panel_in_either_view(crate::app::PanelKind::Files)
                    || app.panel_in_either_view(crate::app::PanelKind::Project);
                let (files_find_focused, project_find_focused) = if find_panel_visible {
                    crate::runtime::run_operate(
                        &mut interface,
                        renderer,
                        &mut preview::CaptureFindFocus,
                    );
                    (
                        preview::take_find_focused(crate::preview::ViewerPanel::Files),
                        preview::take_find_focused(crate::preview::ViewerPanel::Project),
                    )
                } else {
                    (false, false)
                };

                // SSH/Database 新增/编辑表单:同款每帧真实焦点
                // 查询,替换掉旧版"表单是否打开"的粗粒度信号
                // (2026-09 用户反馈两次根因:切走面板不关表单、
                // 面板与 Agent 终端分栏同屏时表单开着但焦点其实
                // 在终端——面板"是否可见"不等于字段"是否真聚焦",
                // 只有每帧查真实焦点才两种场景都对)。只在对应
                // 面板可能可见时才跑遍历,省一次无谓的树遍历
                // (面板都不可见,表单也不可能被渲染更不可能持有
                // 真焦点)。
                let ssh_panel_visible = matches!(app.left_view(), crate::app::PanelKind::Ssh)
                    || app.right_view == crate::app::PanelKind::Ssh;
                let ssh_form_focused = if ssh_panel_visible {
                    crate::runtime::run_operate(
                        &mut interface,
                        renderer,
                        &mut extensions::ssh::CaptureFormFocus,
                    );
                    extensions::ssh::take_form_focused()
                } else {
                    false
                };
                let database_panel_visible =
                    matches!(app.left_view(), crate::app::PanelKind::Database)
                        || app.right_view == crate::app::PanelKind::Database;
                let database_form_focused = if database_panel_visible {
                    crate::runtime::run_operate(
                        &mut interface,
                        renderer,
                        &mut extensions::database::CaptureFormFocus,
                    );
                    extensions::database::take_form_focused()
                } else {
                    false
                };

                // 浏览器地址栏(Stage 3)同款每帧真实焦点查询:
                // 与 Files 搜索框完全同构。`PanelKind::Web` 是浏览器
                // 面板对应的 left_view 取值(同 FocusIntent::Browser
                // 分支查 PanelKind::Web 的既有用法)。首页
                // (`is_home()`)恒渲染全局浏览器 `home_browser`,是跟
                // 工作区 `ws.browser` 独立的另一个实例,`active_
                // workspace()` 在首页上恒为 `None`——两种情况都要跑
                // 这个查询,否则首页地址栏永远探测不到焦点(代码审阅
                // 时发现的既有缺口,读写目标的分流在 `App::
                // browser_addr_focused`/`set_browser_addr_focused`
                // 里做,这里只负责查询)。同样只把结果存进局部量,
                // 写回 app 要等 `interface` 释放借用之后。
                let browser_addr_focused = if matches!(app.left_view(), crate::app::PanelKind::Web)
                    || matches!(app.right_view(), crate::app::PanelKind::Web)
                    || app.is_home()
                {
                    crate::runtime::run_operate(
                        &mut interface,
                        renderer,
                        &mut extensions::browser::CaptureAddrFocus,
                    );
                    extensions::browser::take_addr_focused()
                } else {
                    false
                };

                // 浏览器查找框:同款每帧查真实焦点,条开着才查(左右两栏、首页都算)。
                let browser_find_focused = app.browser_find_open() && {
                    crate::runtime::run_operate(
                        &mut interface,
                        renderer,
                        &mut extensions::browser::CaptureFindFocus,
                    );
                    extensions::browser::take_find_focused()
                };

                // Todo 分类树行内改名框:同款每帧查真实
                // 焦点态,只在 Todo 左栏可见时跑。
                let category_rename_focused =
                    if matches!(app.left_view(), crate::app::PanelKind::Todo) {
                        crate::runtime::run_operate(
                            &mut interface,
                            renderer,
                            &mut extensions::todo::CaptureCategoryRenameFocus,
                        );
                        extensions::todo::take_category_rename_focused()
                    } else {
                        false
                    };

                // Todo 任务详情弹窗的回复框:同款每帧查真实
                // 焦点态(Todo 浮层都长在当前总布局里)。
                let detail_reply_focused = if matches!(app.left_view(), crate::app::PanelKind::Todo)
                {
                    crate::runtime::run_operate(
                        &mut interface,
                        renderer,
                        &mut extensions::todo::CaptureDetailReplyFocus,
                    );
                    extensions::todo::take_detail_reply_focused()
                } else {
                    false
                };

                // 首页项目搜索框(Stage 4):同款每帧查真实焦点态。
                let home_search_focused = if app.is_home() {
                    crate::runtime::run_operate(
                        &mut interface,
                        renderer,
                        &mut crate::chrome::homespace::CaptureHomeSearchFocus,
                    );
                    crate::chrome::homespace::take_home_search_focused()
                } else {
                    false
                };

                // 会话列表搜索框:同款每帧查真实焦点态。该面板
                // (`PanelKind::Conversations`)默认挂右栏,但跟其它
                // 面板一样可以被拖到左栏(见 `App::rail_cross_apply`),
                // 所以两侧都要查,不能只看 `left_view()`(同浏览器
                // 地址栏 `browser_addr_focused` 两侧都查的既有处理)。
                let conversation_search_focused =
                    if matches!(app.left_view(), crate::app::PanelKind::Conversations)
                        || app.right_view == crate::app::PanelKind::Conversations
                    {
                        crate::runtime::run_operate(
                            &mut interface,
                            renderer,
                            &mut extensions::conversations::CaptureConversationSearchFocus,
                        );
                        extensions::conversations::take_conversation_search_focused()
                    } else {
                        false
                    };

                // Git Log commit 搜索框:同款每帧查真实焦点态。该面板
                // 默认挂左栏,但同样可以被拖到右栏(见
                // `App::rail_cross_apply`),两侧都要查,同
                // `conversation_search_focused` 的既有处理。
                let git_log_search_focused =
                    if matches!(app.left_view(), crate::app::PanelKind::GitLog)
                        || app.right_view == crate::app::PanelKind::GitLog
                    {
                        crate::runtime::run_operate(
                            &mut interface,
                            renderer,
                            &mut extensions::git_log::CaptureSearchFocus,
                        );
                        extensions::git_log::take_search_focused()
                    } else {
                        false
                    };

                // 项目名称编辑框(Stage 6):渲染在 `PanelKind::
                // Project`,同款每帧查真实焦点态。Project 面板
                // 可被拖到左右任一栏(见 `rail_cross_apply`),
                // 两侧都要查——只查 `left_view()` 时,面板挂右栏
                // 的聚焦态永远为假,键盘放行闸门不触发,输入的
                // 字符会同时落进 PTY(agent 输入框)。
                let name_edit_focused = if app.panel_in_either_view(crate::app::PanelKind::Project)
                {
                    crate::runtime::run_operate(
                        &mut interface,
                        renderer,
                        &mut extensions::project::CaptureNameEditFocus,
                    );
                    extensions::project::take_name_edit_focused()
                } else {
                    false
                };

                // 项目描述编辑框:同 `name_edit_focused`,渲染在
                // `PanelKind::Project`,每帧查真实焦点态,两侧都查
                // (同上面的既有处理)。
                let description_edit_focused =
                    if app.panel_in_either_view(crate::app::PanelKind::Project) {
                        crate::runtime::run_operate(
                            &mut interface,
                            renderer,
                            &mut extensions::project::CaptureDescriptionEditFocus,
                        );
                        extensions::project::take_description_edit_focused()
                    } else {
                        false
                    };

                // IME 组字预览浮层的落点 + 内容,`State::Updated`
                // 分支下面填充,画在 `interface.draw()` 之后
                // (见下方"画 IME 组字预览浮层"注释)。
                let mut ime_overlay: Option<(Rectangle, String)> = None;

                // Update the mouse cursor(见 `apply_mouse_cursor`
                // 文档:事件路径也调它,两条路径都要刷)。
                if let user_interface::State::Updated {
                    mouse_interaction,
                    input_method,
                    ..
                } = state
                {
                    apply_mouse_cursor(window, app, webview_rects, mouse_interaction);

                    // IME 候选窗跟随文本光标:优先用 iced 自己
                    // 算出的 `input_method.cursor`(任何原生
                    // text_input 聚焦且要 IME 时都会给出精确
                    // 位置——这套手写的低层事件循环不像标准
                    // `iced_winit::program::run` 那样自动替我们
                    // 调 `set_ime_cursor_area`/画组字预览浮层,
                    // 这两件事以前都没人接,候选窗与组字文字
                    // 因此一律钉在终端光标位置或者干脆画不出来
                    // (2026-08-21 修复)。没有任何原生控件要 IME
                    // 时(`Disabled`,包括终端聚焦的情况——终端
                    // 不是 iced 控件)才退回终端光标的手写算法。
                    match input_method {
                        InputMethod::Enabled {
                            cursor, preedit, ..
                        } => {
                            window.set_ime_cursor_area(
                                winit::dpi::LogicalPosition::new(cursor.x, cursor.y),
                                winit::dpi::LogicalSize::new(cursor.width.max(1.0), cursor.height),
                            );
                            if let Some(p) = preedit
                                && !p.content.is_empty()
                            {
                                ime_overlay = Some((cursor, p.content));
                            }
                        }
                        InputMethod::Disabled => {
                            let scale = window.scale_factor();
                            let size = window.inner_size();
                            let (lw, lh) = (
                                size.width as f32 / scale as f32,
                                size.height as f32 / scale as f32,
                            );
                            let (ix, iy, ih) = app.ime_cursor_area(lw, lh);
                            window.set_ime_cursor_area(
                                winit::dpi::LogicalPosition::new(ix, iy),
                                winit::dpi::LogicalSize::new(1.0, ih),
                            );
                        }
                    }
                }

                // Draw the interface
                interface.draw(renderer, &Theme::Dark, &renderer::Style::default(), *cursor);

                // 画 IME 组字预览浮层:iced 的 `text_input` 自己
                // 不画组字中的文字(只上报 `InputMethod`,标准
                // `iced_winit::program::run` 才会把它画成一层
                // "over-the-spot" 浮层),这套手写事件循环没有
                // 这层运行时,只能自己补——半透明底 + 描边下划线,
                // 视觉上照抄终端自己那份组字预览
                // (`term_view.rs` 的 `preedit` 绘制)。粗略估算
                // 宽度(字符数 × 近似字宽),不做精确度量/换行,
                // 同终端那份一贯的"先简单实现"取舍。
                if let Some((cursor, content)) = ime_overlay {
                    let font_size = byteui::theme::font::body() as f32;
                    let char_w = font_size * 0.6;
                    let width = (unicode_width::UnicodeWidthStr::width(content.as_str()) as f32
                        * char_w)
                        .max(char_w);
                    let height = cursor.height.max(font_size * 1.4);
                    let bounds =
                        Rectangle::new(Point::new(cursor.x, cursor.y), Size::new(width, height));
                    renderer.with_layer(Rectangle::INFINITE, |renderer| {
                        renderer.fill_quad(
                            renderer::Quad {
                                bounds,
                                ..renderer::Quad::default()
                            },
                            Color {
                                a: 0.25,
                                ..byteui::theme::color::current().cream
                            },
                        );
                        renderer.fill_text(
                            text::Text {
                                content,
                                bounds: Size::new(width, height),
                                size: Pixels(font_size),
                                line_height: text::LineHeight::default(),
                                font: renderer.default_font(),
                                align_x: text::Alignment::Left,
                                align_y: alignment::Vertical::Top,
                                shaping: text::Shaping::Advanced,
                                wrapping: text::Wrapping::None,
                            },
                            Point::new(cursor.x, cursor.y),
                            byteui::theme::color::current().cream,
                            bounds,
                        );
                        renderer.fill_quad(
                            renderer::Quad {
                                bounds: Rectangle::new(
                                    Point::new(cursor.x, cursor.y + height - 2.0),
                                    Size::new(width, 2.0),
                                ),
                                ..renderer::Quad::default()
                            },
                            byteui::theme::color::current().cream,
                        );
                    });
                }

                *cache = interface.into_cache();

                for message in frame_messages {
                    if matches!(
                        message,
                        Message::SshTerminalMeasured(..)
                            | Message::Database(
                                crate::extensions::database::Message::GridShown(..)
                                    | crate::extensions::database::Message::GridResized(..)
                            )
                    ) {
                        app.update(message);
                        window.request_redraw();
                    }
                }

                // `interface` 已被消费,对 `app` 的不可变借用
                // 随之释放——之前算好的 Files 搜索框真实焦点
                // 现在才写回工作区(供下一帧键盘路由
                // `files_search_focused` 消费)。每帧都重写,
                // 即使值没变也幂等,无副作用。
                app.set_files_search_focused(files_focused);
                app.set_home_project_search_focused(home_search_focused);
                app.set_tree_edit_focused(tree_edit_focused);
                app.set_category_rename_focused(category_rename_focused);
                app.set_detail_reply_focused(detail_reply_focused);
                app.set_project_name_focused(name_edit_focused);
                app.set_project_description_focused(description_edit_focused);
                app.set_conversation_search_focused(conversation_search_focused);
                app.set_git_log_search_focused(git_log_search_focused);
                app.set_find_query_focused(crate::app::PanelKind::Files, files_find_focused);
                app.set_find_query_focused(crate::app::PanelKind::Project, project_find_focused);
                app.set_ssh_form_focused(ssh_form_focused);
                app.set_database_form_focused(database_form_focused);

                // 同上,浏览器地址栏的真实焦点态现在才写回工作区
                // (供下一帧键盘路由 `browser_addr_focused` 消费)。
                app.set_browser_addr_focused(browser_addr_focused);
                app.set_browser_find_focused(browser_find_focused);

                // 关闭掉 `iced_graphics` 的 `web-colors` 后(见根
                // Cargo.toml 的 `[patch]`: 阻断 umbrella `iced`
                // default 特性里的 `web-colors`, 恢复 sRGB 伽马校正),
                // `iced_renderer::Renderer` 不再是 `wgpu+tiny-skia`
                // 的 fallback 枚举, 而直接就是 `iced_wgpu::Renderer`,
                // 因此这里不再分支, 直接 present。
                renderer.present(None, frame.texture.format(), &view, viewport);

                // Present the frame
                frame.present();
            }
            Err(error) => match error {
                wgpu::SurfaceError::OutOfMemory => {
                    panic!(
                        "Swapchain error: {error}. \
                        Rendering cannot continue."
                    )
                }
                _ => {
                    // Try rendering again next frame.
                    window.request_redraw();
                }
            },
        }
    }
}
