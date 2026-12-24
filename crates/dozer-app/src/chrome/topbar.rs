// crates/dozer-app/src/topbar.rs
//! 顶栏:Dozer Home 按钮 + 项目页签行(拥挤时均分收窄 + 拖拽换位 + "＋"
//! 新增项目菜单)。跟 Rail/Terminal/tab_widget/webview_geometry 那四轮
//! 不同,这里的函数唯一调用方就是 `app.rs` 自己的 `view()`——没有别的
//! 模块跨模块调用,纯粹是给这块本来就自成一体的 view 代码单独开一个
//! 文件,不是因为多处共享。项目页签的拖拽换位(`TabGroup::Project`)
//! 沿用现状,内联自己的 `MouseArea::on_move` 接线(不复用
//! `terminal.rs::tab_drag_surface`——那个已确认是终端专属,各 tab 组
//! 各自接自己的拖拽线)。
//!
//! `project_tab_switch`/`project_tab_opened` 等真正打开/关闭项目的
//! 内核编排方法不在这里,留在 `app.rs`。

use crate::app::{
    App, AppPage, HoverId, Message, TabGroup, TopbarButton, WorkspaceSlot, controlled_tooltip,
    project_dot, top_bar_font,
};
use crate::menu_spec::{MenuSpec, MenuSpecItem};
use crate::theme;
use crate::workspace::Workspace;
use byteui::interaction::{icons, tabs};
use dozer_core::protocol::{AgentKind, AgentState, ProjectInfo};
use iced_widget::core::border::Radius;
use iced_widget::core::mouse;
use iced_widget::core::{Border, Color, Element, Length, Padding};
use iced_widget::tooltip;
use iced_widget::{MouseArea, button, column, container, responsive, row, stack, text};

/// 顶栏 Home 按钮(D1)：Lucide house(`IconKind::Home`) + "Dozer"文字,视觉、
/// 高度、选中态样式与右侧项目页签(`project_tab_item`)完全一致——同一份
/// `tab_h`、同一套 hover 胶囊/选中态实底+底部强调线,只是没有状态点和关闭
/// 按钮。恒在最左、不参与 `project_tabs_row` 的拥挤收窄——与当前项目页签
/// 行"＋"按钮同款的"固定位不参与收窄"处理。点它进首页(`AppPage::Home`)。
///
/// `active` 由调用方传入 `current_page == AppPage::Home`,与项目页签的
/// `active_project_id == Some(id)` 是两套独立状态,靠调用方各自互斥地计算
/// (见 `top_bar`/`project_tabs_row`),不然会出现两边同时"选中"的视觉冲突。
fn dozer_home_tab<'a>(
    active: bool,
    title_hover_t: f32,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    // 与 `project_tab_item` 用同一份高度公式,保证两者视觉同高、顶边对齐。
    let sq = byteui::theme::icon_size::rail() + 14.0;
    let tab_h = (byteui::theme::geometry::top_bar_height() + sq) / 2.0;

    // 标题(图标 + "Dozer" 文字)颜色:选中态恒为金 `#F2D94E`(甲方动作专属色,
    // 与项目页签一致);未选中态静止 DIM,hover 时随 `title_hover_t` 平滑过渡
    // 到金(同一套悬停动画,见 `HoverId::HomeTab`)。
    let title_color = if active {
        byteui::theme::color::current().gold
    } else {
        byteui::theme::color::mix(
            byteui::theme::color::current().dim,
            byteui::theme::color::current().gold,
            title_hover_t,
        )
    };

    // `height(Fill)` + `align_y(Center)` 缺一不可:与 `project_tab_item` 同一处
    // iced 按钮布局 quirk——`button` 只加 padding、不回收多余竖向空间,内层
    // `row` 的 `align_y(Center)` 因此形同虚设,必须让这层 `container` 撑满按钮
    // 内容区、自己吃掉那截空间才能真正居中,否则 icon + "Dozer" 贴顶。这里
    // `width(Fill)` 与该项目页签同款,内层 icon / 文字才会稳稳落在按钮垂直中线。
    let label = container(
        row![
            icons::view(
                icons::IconKind::Home,
                byteui::theme::icon_size::home(),
                title_color
            ),
            text("Dozer")
                .font(top_bar_font())
                .size(byteui::theme::font::body())
                .color(title_color),
        ]
        .spacing(6)
        .align_y(iced_widget::core::Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_y(iced_widget::core::Alignment::Center);

    // 未选中态 hover 时画一条与项目页签同款的胶囊背景(`TAB_HOVER`);选中态
    // 不参与 hover 提亮,同 `project_tab_item::select`。`width(Shrink)` 让这枚
    // 品牌页签只包住 icon + "Dozer" 本身,不抢顶栏横向空间(项目页签是
    // `Fill` 因为它要均分页签行宽度)。
    let select = button(label)
        .on_press(Message::TopBarHome)
        .width(Length::Shrink)
        .height(Length::Fixed(tab_h))
        .padding([0, 14])
        .style(move |_t: &iced_widget::Theme, s| {
            let mut st = button::Style {
                background: None,
                text_color: title_color,
                ..button::Style::default()
            };
            if !active && let button::Status::Hovered = s {
                st.background = Some(byteui::theme::color::current().tab_hover.into());
                st.border = Border {
                    radius: 8.0.into(),
                    ..Border::default()
                };
            }
            st
        });
    // 标题文字的 hover 变色走 `MouseArea` + `HoverId::HomeTab`(与项目页签的
    // `ProjectTabItem` 同款叠层:`MouseArea` 只抓 enter/exit 事件,按下仍由
    // 底层 `select` 按钮处理),驱动 `title_color` 从 DIM 平滑过渡到 GOLD。
    let select = MouseArea::new(select)
        .on_enter(Message::Hover(HoverId::HomeTab, true))
        .on_exit(Message::Hover(HoverId::HomeTab, false));

    // 选中态:实底背景(左上/右上圆角) + 底部 1px 强调线,与 `project_tab_item`
    // 同一手法——`stack!` 叠加而非 `column!`,避免强调线瓜分 `select` 的
    // `Fixed` 高度导致文字居中基准跟项目页签错位(见该函数同一处注释)。
    let inner: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> = if active {
        container(stack![
            select,
            container(
                container(iced_widget::space::Space::new())
                    .width(Length::Fill)
                    .height(Length::Fixed(1.0))
                    .style(|_t: &iced_widget::Theme| container::Style {
                        background: Some(byteui::theme::color::current().tab_active_border.into()),
                        ..container::Style::default()
                    }),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(iced_widget::core::alignment::Vertical::Bottom),
        ])
        .into()
    } else {
        select.into()
    };

    let tab_box = container(inner)
        .height(Length::Fixed(tab_h))
        .clip(true)
        .style(move |_t: &iced_widget::Theme| {
            if active {
                container::Style {
                    background: Some(byteui::theme::color::current().tab_active_bg.into()),
                    border: Border {
                        radius: Radius {
                            top_left: 8.0,
                            top_right: 8.0,
                            ..Radius::default()
                        },
                        ..Border::default()
                    },
                    ..container::Style::default()
                }
            } else {
                container::Style::default()
            }
        });

    // 外层贴底对齐,与项目页签在 `project_tabs_row` 里的贴底方式一致
    // (那边靠 `responsive` 闭包最外层 `container(...).height(Fill).align_y(End)`,
    // 见该函数注释),这样两者的顶边才能真正对齐,而不是像旧版那样一个居中
    // 一个贴底、靠公式凑巧对齐。
    container(tab_box)
        .height(Length::Fill)
        .align_y(iced_widget::core::alignment::Vertical::Bottom)
        .into()
}

/// GUI 与它连着的 `dozerd` 不是同一次发布。`daemon` 为 `None` = 它没报版本(比这个检查还旧)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReleaseSkew {
    pub(crate) daemon: Option<String>,
    pub(crate) app: String,
}

/// 比较 GUI 与 `dozerd` 的发布版本。`app` 为 `None`(GUI 不在 `.app` 里,即开发构建)时没有可比的
/// 发布版本,一律不提示,免得 `cargo run` 时天天报警。
pub(crate) fn release_skew(app: Option<&str>, daemon: Option<&str>) -> Option<ReleaseSkew> {
    let app = app?;
    (daemon != Some(app)).then(|| ReleaseSkew {
        daemon: daemon.map(str::to_owned),
        app: app.to_owned(),
    })
}

/// 本进程启动时所在 `.app` 的发布版本,只读一次(包会在进程运行中被替换,之后再读就读到新包了)。
fn app_release() -> Option<&'static str> {
    static RELEASE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    RELEASE
        .get_or_init(dozer_core::bundle::current_bundle_release)
        .as_deref()
}

/// 要不要提示重启:守护进程报了指纹就只看指纹(只改界面的发版不提示),版本号只用于显示;
/// 旧守护进程没有指纹,沿用版本号比较的结果。
pub(crate) fn daemon_skew(
    own: &str,
    daemon: Option<&str>,
    by_release: Option<ReleaseSkew>,
) -> Option<ReleaseSkew> {
    match daemon {
        Some(daemon) if daemon == own => None,
        Some(_) => by_release.or_else(|| {
            // 版本号相同或读不到(开发构建)但内容不同。
            Some(ReleaseSkew {
                daemon: None,
                app: app_release().unwrap_or("dev").to_string(),
            })
        }),
        None => by_release,
    }
}

/// 顶栏 daemon 状态徽标的内容:`App.daemon_unavailable` 有值(dozerd 不可用这个**持久
/// 状态**)才显示,返回 `(标签, 悬停详情)`。另有一种"在跑但过旧"(`outdated`,来自
/// `Client::daemon_is_outdated`):旧 dozerd 下 `dozer-hook` 放弃上报,agent 状态/模型
/// 不再更新,只能重启它恢复;不可用优先于过旧(都显示时说"不可用")。详情为空白时给兜底文案——状态本身是真的,
/// 不能因为没有文案就把徽标藏起来。文案按 `locale` 现取(i18n Task 06),切换语言即刷新。
pub(crate) fn daemon_badge(
    unavailable: Option<&crate::app::DaemonUnavailable>,
    outdated: bool,
    skew: Option<&ReleaseSkew>,
    locale: &str,
) -> Option<(String, String)> {
    use crate::app::DaemonUnavailable;
    use crate::i18n::{host_text, host_text_args};
    if unavailable.is_none()
        && !outdated
        && let Some(skew) = skew
    {
        let unknown = host_text("topbar.daemon_release_unknown", "unknown", locale);
        let daemon = skew.daemon.clone().unwrap_or(unknown);
        return Some((
            host_text("topbar.daemon_outdated", "Restart dozerd", locale),
            host_text_args(
                "topbar.daemon_release_skew_detail",
                "dozerd is running release {daemon}, but this app is {app}. Newer features may not work until dozerd is restarted. Open Settings and restart dozerd (running sessions will end).",
                locale,
                &[("daemon", &daemon), ("app", &skew.app)],
            ),
        ));
    }
    if unavailable.is_none() && outdated {
        return Some((
            host_text("topbar.daemon_outdated", "Restart dozerd", locale),
            host_text(
                "topbar.daemon_outdated_detail",
                "dozerd is older than this app, so agent status, model and activity are not updating. Open Settings and restart dozerd (running sessions will end).",
                locale,
            ),
        ));
    }
    let label = host_text("topbar.daemon_unavailable", "dozerd unavailable", locale);
    unavailable.map(|state| {
        let detail = match state {
            DaemonUnavailable::Stopped => host_text(
                "topbar.daemon_stopped_detail",
                "dozerd is stopped; some features are unavailable",
                locale,
            ),
            DaemonUnavailable::StartupError(detail) if detail.trim().is_empty() => host_text(
                "topbar.daemon_unreachable_detail",
                "Cannot connect to dozerd",
                locale,
            ),
            DaemonUnavailable::StartupError(detail) => detail.clone(),
        };
        (label.clone(), detail)
    })
}

/// daemon 不可用徽标:红色小标签,点击打开设置("高级"区块里有"重新启动 dozerd"),
/// 悬停显示详情。**不占布局**(顶栏右侧固定高度的行内一个小标签),且顶栏在首页/空态/
/// 工作区三种页面里都存在,所以它是这个状态唯一的展示位。
///
/// 没有复用 `icons::icon_button_entry`:那是"图标 + 金色 hover"的形态,颜色固定为金
/// (甲方动作专属色,不能拿来表示故障),也没有文字标签——形态明显不同,所以自绘。
fn daemon_badge_view(
    app: &App,
) -> Option<Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer>> {
    let skew = daemon_skew(
        dozer_fingerprint::DOZERD,
        app.client.daemon_fingerprint().as_deref(),
        release_skew(app_release(), app.client.daemon_release().as_deref()),
    );
    let (label, detail) = daemon_badge(
        app.daemon_unavailable.as_ref(),
        app.client.daemon_is_outdated(),
        skew.as_ref(),
        app.locale.active_locale(),
    )?;
    let colors = byteui::theme::color::current();
    let red = colors.red;
    let chip = button(
        text(format!("⚠ {label}"))
            .size(byteui::theme::font::label())
            .color(red)
            .shaping(iced_widget::text::Shaping::Advanced),
    )
    .padding(Padding {
        top: 2.0,
        right: 8.0,
        bottom: 2.0,
        left: 8.0,
    })
    .on_press(Message::SettingsOpen)
    .style(move |_t: &iced_widget::Theme, status: button::Status| {
        let alpha = if matches!(status, button::Status::Hovered) {
            0.24
        } else {
            0.12
        };
        button::Style {
            background: Some(Color { a: alpha, ..red }.into()),
            text_color: red,
            border: Border {
                color: red,
                width: 1.0,
                radius: 10.0.into(),
            },
            ..button::Style::default()
        }
    });
    let bubble = container(
        text(detail.to_string())
            .size(12)
            .color(colors.cream)
            .shaping(iced_widget::text::Shaping::Advanced),
    )
    .padding([5, 9]);
    Some(
        iced_widget::Tooltip::new(chip, bubble, tooltip::Position::Bottom)
            .gap(4)
            .style(icons::tooltip_bubble_style())
            .into(),
    )
}

pub(crate) fn top_bar(
    app: &App,
) -> Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> {
    // Dozer 字标做成按钮:house 图标(`IconKind::Home`) + "Dozer"文字,
    // 点它进首页(`AppPage::Home`)。Dozer 页签:视觉与右侧项目页签一致,
    // 恒在最左、不参与拥挤收窄(D1)。
    let title = dozer_home_tab(
        app.current_page == AppPage::Home,
        app.hover_progress(HoverId::HomeTab),
    );

    // 页签行占满标题与右侧之间的全部空间。裁剪与翻页在 `project_tabs_row`
    // 内部做(只裁页签本身,箭头与"＋"钉在裁剪区外),这里**不能**再套一层
    // `clip`——那会把"＋"和箭头一起裁掉,正是要修的问题。
    // 贴底对齐在 `project_tabs_row` 内部(`responsive` 闭包里)完成,这里
    // 套 `align_y` 对它不起作用,见该函数内注释。
    let tabs = container(project_tabs_row(app)).width(Length::Fill);

    // 竖直方向不再自己接管对齐(此前贴底对齐过一版,2026-09-16 用户反馈
    // 效果不好)——退回吃外层 `bar` 的 `align_y(Center)`,在顶栏自身固定
    // 40px 高度内垂直居中;真正跟 rail 按钮对齐靠下面 `region.padding.right`
    // 那个值(见其注释),不靠竖直方向这里做文章。
    let mut right = row![]
        .spacing(10)
        .align_y(iced_widget::core::Alignment::Center);
    if let Some(badge) = daemon_badge_view(app) {
        right = right.push(badge);
    }
    right = right.push(icons::icon_button_entry(
        icons::IconKind::Settings,
        byteui::theme::icon_size::rail(),
        false,
        false,
        app.hover_progress(HoverId::Topbar(TopbarButton::Settings)),
        false,
        byteui::theme::geometry::tab_button_size(),
        true,
        Message::SettingsOpen,
        move |hovered| Message::Hover(HoverId::Topbar(TopbarButton::Settings), hovered),
        crate::i18n::host_text("topbar.settings", "Settings", app.locale.active_locale()),
    ));

    let region = theme::region::top_bar();
    let bar = row![title, tabs, right]
        .spacing(region.gap)
        .padding(region.padding)
        .height(Length::Fixed(byteui::theme::geometry::top_bar_height()))
        .align_y(iced_widget::core::Alignment::Center);

    // 双击顶栏空白处缩放窗口(原生标题栏没了之后,系统"双击标题栏缩放"
    // 手势只在它认为仍是标题栏的那一条区域生效,顶栏其余空白靠这层背景
    // MouseArea 手动补上)。放在 `bar` 下面这一层——iced 的点击命中是
    // 子先父后/上先下后,`bar` 里真正的按钮(页签/加号/箭头)会先吃掉
    // 落在它们身上的点击,双击事件只有落在没有任何控件的空白处才会穿透
    // 到这层背景,不会误吞正常的页签交互。
    let background = MouseArea::new(
        container(iced_widget::Space::new())
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_double_click(Message::TopBarDoubleClick);

    container(stack![background, bar])
        .width(Length::Fill)
        .height(Length::Fixed(byteui::theme::geometry::top_bar_height()))
        .style(move |_t: &iced_widget::Theme| container::Style {
            background: region.background.map(Into::into),
            border: region.border.unwrap_or_default(),
            ..container::Style::default()
        })
        .into()
}

/// 一个项目页签渲染需要的三样东西:名字、状态点、id。抽出来是为了让宽度
/// 估算(`tab_window` 要各页签宽)与渲染读同一份数据,不各遍历一次
/// `project_order` 走岔。
fn project_tab_entries(app: &App) -> Vec<ProjectTabEntry> {
    app.project_order
        .iter()
        // `project_order` 与 `projects` 理论上恒一致;真出现孤儿 id 时跳过
        // 渲染而不是 panic——顺序表是要写盘的,不值得为一条脏数据崩掉 GUI。
        .filter_map(|id| app.projects.get(id).map(|slot| (*id, slot)))
        .map(|(id, slot)| match slot {
            // `Stub` 没有会话列表,但启动恢复时按 daemon 的会话快照算过一次
            // 状态点(见 [`stub_activity`]),用那份"重启时已知"的结果。
            WorkspaceSlot::Stub { info, activity } => ProjectTabEntry {
                id,
                name: info.name.clone(),
                dot: *activity,
            },
            WorkspaceSlot::Loaded(ws) => ProjectTabEntry {
                id,
                name: ws
                    .project
                    .as_ref()
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| {
                        crate::i18n::host_text(
                            "common.loading",
                            "Loading…",
                            app.locale.active_locale(),
                        )
                    }),
                dot: project_tab_dot(ws),
            },
        })
        .collect()
}

/// 见 [`project_tab_entries`]。
struct ProjectTabEntry {
    id: i64,
    name: String,
    /// 状态点颜色;`None` = 不画状态点。
    dot: Option<Color>,
}

/// 顶栏项目页签行:固定默认宽 + 拥挤时均分收窄的页签 + 紧跟最后一片页签之后的"＋"。
///
/// 每片页签的宽度按如下规则算(`project_tab_max_width()` 即"默认/合适宽"):
/// 页签少、每片都能容下默认宽时,统一用默认宽(左对齐,右侧留白,不撑爆);
/// 页签多到塞不下默认宽时,按可用宽均分,每片窄于默认宽(随实际拥挤程度收窄)。
/// 这样少数页签始终是固定的"默认宽度",只有真挤了才缩。可用宽在布局期由
///
/// `responsive` 实时拿到(不引入窗口尺寸依赖),再扣掉"＋"按钮与各处 gap。
fn project_tabs_row(
    app: &App,
) -> Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> {
    // `active_project_id` 记的是"最后聚焦的项目",跟 Dozer Home 页签是否被
    // 选中的 `current_page` 是两套独立状态(见 `dozer_home_tab` 注释)——切去
    // Home 时 `active_project_id` 不会被清空(方便切回来时记得原项目),所以
    // 页签的"选中"视觉要额外拿 `current_page` 挡一道,否则 Home 和某个项目
    // 页签会同时高亮。
    let active_project_id = (app.current_page == AppPage::Workspace)
        .then_some(app.active_project_id)
        .flatten();
    let entries = project_tab_entries(app);
    let n = entries.len();

    // `responsive` 在每轮布局把页签区可用宽交给闭包,闭包据此算每片宽。
    responsive(move |size| {
        let gap = byteui::theme::geometry::project_tab_gap();
        let default_w = byteui::theme::geometry::project_tab_max_width();
        // 预留"＋"按钮与其紧跟最后一片页签的 gap(页签内部还有 n-1 道 gap),
        // 避免页签在拥挤时压到"＋"上。
        let reserved =
            byteui::theme::geometry::project_tab_add_button_width() + (n as f32 + 1.0) * gap;
        let avail = (size.width - reserved).max(0.0);
        // 每片目标宽:少页签用默认宽(固定);多到塞不下默认宽才均分收窄。
        let per_tab = if n == 0 {
            default_w
        } else {
            let fit = avail / n as f32;
            if fit >= default_w { default_w } else { fit }
        };
        let per_tab = per_tab.max(0.0);

        let mut tabs = row![]
            .spacing(gap)
            .align_y(iced_widget::core::Alignment::Center)
            .width(Length::Shrink); // 固定宽,不撑满;右侧留白把"＋"顶到最右
        // 分割竖线高度:顶栏高的约 45%,在行内 `align_y(Center)` 自然垂直居中。
        let sep_h = byteui::theme::geometry::top_bar_height() * 0.45;
        let make_sep = || {
            container(iced_widget::space::Space::new())
                .width(Length::Fixed(1.0))
                .height(Length::Fixed(sep_h))
                .style(|_t: &iced_widget::Theme| container::Style {
                    background: Some(byteui::theme::color::current().border.into()),
                    ..container::Style::default()
                })
        };
        for (i, entry) in entries.iter().enumerate() {
            let active = active_project_id == Some(entry.id);
            let close_hover_t = app.hover_progress(HoverId::ProjectTabClose(entry.id));
            let title_hover_t = app.hover_progress(HoverId::ProjectTabItem(entry.id));
            let item = project_tab_item(ProjectTabItem {
                id: entry.id,
                name: entry.name.clone(),
                dot: entry.dot,
                active,
                close_hover_t,
                title_hover_t,
                show_tooltip: app.hover_tooltip_ready(HoverId::ProjectTabItem(entry.id)),
            });
            // 固定宽:少页签时为默认宽,挤时为均分窄宽(Chrome 式收窄)。
            let cell = container(item).width(Length::Fixed(per_tab));
            // 拖拽换位:按住页签(选中处理已把 `tab_drag` 置位)后光标扫过哪个
            // 页签,这个 `on_move` 就按它发 `TabDragMove`,完成换位。
            let armed = app.dragging_group(TabGroup::Project);
            let mut surface = MouseArea::new(cell).on_move(move |_| Message::TabDragMove {
                group: TabGroup::Project,
                index: i,
            });
            if armed {
                surface = surface.interaction(mouse::Interaction::Grabbing);
            }
            tabs = tabs.push(surface);
            // 仅当"当前"与"下一个"页签都未选中时,二者之间插一条小竖线做
            // 分割;只要相邻任意一侧是选中态,那一侧就不画(选中页签左右都
            // 干净,既不被竖线打断,也把"当前页签"在视觉上独立出来)。
            if i + 1 < n {
                let next_active = active_project_id == Some(entries[i + 1].id);
                if !active && !next_active {
                    tabs = tabs.push(make_sep());
                }
            }
        }
        // 页签组与"＋"之间也补一条尾分割线(同"挨着选中页签不画"规则——
        // 最后一片页签被选中时不画,保持选中页签右侧干净)。
        if let Some(last) = entries.last()
            && active_project_id != Some(last.id)
        {
            tabs = tabs.push(make_sep());
        }

        let add = icons::icon_button_entry(
            icons::IconKind::SquarePlus,
            byteui::theme::icon_size::row(),
            false,
            false,
            app.hover_progress(HoverId::Topbar(TopbarButton::AddProject)),
            false,
            byteui::theme::geometry::tab_button_size(),
            true,
            Message::ProjectAddMenuToggle,
            move |hovered| Message::Hover(HoverId::Topbar(TopbarButton::AddProject), hovered),
            crate::i18n::host_text(
                "topbar.open_project",
                "Open project",
                app.locale.active_locale(),
            ),
        );

        // 页签(固定宽,左对齐) + "＋"紧邻最后一片页签之后(不再用弹性留白把
        // 它顶到最右——它隶属于页签区,跟在最后一片页签后面,像浏览器新建
        // 页签的 ＋)。
        // 贴底必须在这里(闭包*内部*)包一层 `Length::Fill` + `align_y(End)`
        // 才生效——`responsive` 自身默认已是 Fill×Fill,闭包返回的内容在
        // `Responsive::layout` 里直接贴 (0,0) 摆放,外层 `top_bar()` 包多少层
        // `container(...).align_y(..)` 都摸不到它,曾经这样试过没用。
        container(
            row![tabs, add]
                .spacing(gap)
                .align_y(iced_widget::core::Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(iced_widget::core::Alignment::End)
        .into()
    })
    .into()
}

/// `project_add_menu_popup` 的原生菜单版本,纯数据组装。仅 macOS 编译,
/// 非 mac 平台继续走 `project_add_menu_popup` 的 iced 弹层。数据组装
/// 收拢到 `project_add_menu_spec()`,这里只做 native 转换。
#[cfg(target_os = "macos")]
pub(crate) fn project_add_menu_items(
    recent_projects: &[ProjectInfo],
    open_project_ids: &std::collections::HashSet<i64>,
    active_project_id: Option<i64>,
    locale: &str,
) -> Vec<crate::chrome::native_menu::Item<Message>> {
    crate::menu_spec::to_native(project_add_menu_spec(
        recent_projects,
        open_project_ids,
        active_project_id,
        locale,
    ))
}

/// 顶栏"＋新增项目"菜单内容——native(`project_add_menu_items`)和 iced
/// fallback(`project_add_menu_popup`)共用同一份数据。2026-09-17 迁移时
/// 发现最后一项在两个渲染后端都写"新建项目",而"＋"按钮自己的 tooltip
/// 写"打开项目"——统一成"打开项目"(跟 `Message::ProjectTabPickFolder`
/// 触发的 rfd 文件夹选择器语义一致——是"打开已有目录"不是"新建")。
///
/// `active_project_id` 是当前激活的项目页签(调用方按 `project_tabs_row`
/// 同一套互斥口径算:`current_page == AppPage::Workspace` 才算数)。它本
/// 身是已打开项目、会被下面的 open 过滤掉,但菜单要"选中当前激活的 tab"
/// (2026-09-20 用户反馈)——把它显式插到列表最顶上,用终端 tab 溢出菜单
/// 同款选中态(cream 文字 + 前置 `>` chevron,见
/// `tab_widget::tab_overflow_items`),点了就是切回该页签
/// (`Message::ProjectSelect`)。名字从 `recent_projects` 里查,查不到
/// (不在 daemon 项目表里)就不画这一项。
pub(crate) fn project_add_menu_spec(
    recent_projects: &[ProjectInfo],
    open_project_ids: &std::collections::HashSet<i64>,
    active_project_id: Option<i64>,
    locale: &str,
) -> MenuSpec<Message> {
    let mut spec: MenuSpec<Message> = Vec::new();
    // 当前激活页签置顶 + 选中态(cream + `>`),与 tab 溢出菜单同口径。
    if let Some(id) = active_project_id
        && let Some(info) = recent_projects.iter().find(|p| p.id == id)
    {
        let cream = byteui::theme::color::current().cream;
        spec.push(MenuSpecItem::Entry {
            icon: Some(icons::IconKind::ChevronRight),
            icon_color: Some(cream),
            label: info.name.clone(),
            color: cream,
            enabled: true,
            msg: Message::ProjectSelect(id),
        });
    }
    let mut projects: Vec<&ProjectInfo> = recent_projects
        .iter()
        .filter(|p| !open_project_ids.contains(&p.id))
        .collect();
    projects.sort_by_key(|p| std::cmp::Reverse(p.updated_ms));
    spec.extend(
        projects
            .into_iter()
            .map(|p| MenuSpecItem::entry(None, p.name.clone(), Message::ProjectSelect(p.id))),
    );
    if !spec.is_empty() {
        spec.push(MenuSpecItem::separator());
    }
    spec.push(MenuSpecItem::entry(
        Some(icons::IconKind::FolderOpenDot),
        crate::i18n::host_text("topbar.open_project", "Open Project", locale),
        Message::ProjectTabPickFolder,
    ));
    spec.push(MenuSpecItem::entry(
        Some(icons::IconKind::FolderPlus),
        crate::i18n::host_text("topbar.create_project", "Create Project", locale),
        Message::ProjectCreateOpen,
    ));
    spec
}

/// 顶栏"＋新增项目"按钮的最近项目选择菜单:与 homespace 项目列表同源
/// (`app.recent_projects`,按 `updated_ms` 降序——同
/// `homespace::paginate_recent_projects` 的排序口径,这里不分页,一次
/// 列全),已经开着页签的项目从列表里去掉(点了也只是切过去,不如干脆
/// 不列,少一次无意义点击)。列表下面跟一条分隔线 + "打开项目"项
/// (`Message::ProjectTabPickFolder`,同顶栏按钮原有功能——rfd 文件夹
/// 选择),菜单项列表为空时
/// 不画多余的孤立分隔线。样式走 `crate::chrome::menu`
/// 标准右键菜单原语(同文件树右键菜单基准)。
///
/// 定位:"＋"按钮自己的 x 随已开页签数量浮动(`project_tabs_row` 里页签
/// 是 `Shrink` 宽、"＋"紧跟在最后一片页签之后),不像 `agent_picker_popup`
/// 那样能靠一个固定 padding 蒙对(试过左对齐、右对齐两版固定 padding,
/// 页签数量一变都会跑偏)。改用 `todo::set_calendar_anchor`/
/// `set_dispatch_anchor` 同款手法:开菜单那一刻的 `App::last_cursor`
/// (点击"＋"时的光标逻辑坐标)记进 `project_add_menu_anchor`,菜单锚定
/// 在那个真实坐标上,跟窗口边界钳制一次防止超出右/下边缘(同
/// `todo_calendar_overlay`)。
pub(crate) fn project_add_menu_popup(
    app: &App,
) -> Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> {
    if !app.project_add_menu_open {
        return column![].into();
    }
    let open_ids: std::collections::HashSet<i64> = app.projects.keys().copied().collect();
    // 激活页签判定与 `project_tabs_row` 同一套互斥口径(见该函数注释)。
    let active_project_id = (app.current_page == AppPage::Workspace)
        .then_some(app.active_project_id)
        .flatten();
    let spec = project_add_menu_spec(
        &app.recent_projects,
        &open_ids,
        active_project_id,
        app.locale.active_locale(),
    );
    let row_count = spec.len();
    let list = crate::menu_spec::to_iced(
        spec,
        Length::Fixed(byteui::theme::geometry::menu_item_width()),
    );

    // 全窗口容器 + padding 把弹层推到锚点,窗口边界钳制,手法同
    // `todo_calendar_overlay`。菜单宽是固定值(`menu_item_width`);高是
    // 估算——单行高 ≈ 上下 padding + 正文字号(粗估行高,不追求精确到
    // 像素,与日历弹层"估算尺寸"同一个容忍度),行数含分隔线当一整行算
    // (分隔线矮很多,整体估算偏大一点点,钳制会稍微保守但不会算少导致
    // 真的超出窗口)。
    let (ax, ay) = app.project_add_menu_anchor;
    let (window_w, window_h) = app.window_size;
    let pop_w = byteui::theme::geometry::menu_item_width();
    let region = theme::region::context_menu();
    let item_h = region.padding.top + region.padding.bottom + byteui::theme::font::body() as f32;
    let pop_h = region.padding.top
        + region.padding.bottom
        + row_count as f32 * item_h
        + (row_count.saturating_sub(1)) as f32 * region.gap;
    let x = ax.min((window_w - pop_w).max(0.0));
    let y = ay.min((window_h - pop_h).max(0.0));

    container(list)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(Padding {
            top: y,
            left: x,
            right: 0.0,
            bottom: 0.0,
        })
        .into()
}

/// 单个项目页签的渲染素材。两个悬停进度(`f32`)与两个悬停 id 相邻的
/// `i64`,位置参数容易串位,故具名。
pub(crate) struct ProjectTabItem {
    pub id: i64,
    pub name: String,
    pub dot: Option<Color>,
    pub active: bool,
    /// 关闭按钮的悬停进度(0..=1)。
    pub close_hover_t: f32,
    /// 项目名按钮的悬停进度(0..=1)。
    pub title_hover_t: f32,
    pub show_tooltip: bool,
}

/// 单个项目页签:状态点(可选)+ 项目名的切换按钮 + 关闭按钮。结构与终端
/// `tab_item` 一致(两个平级按钮包在一个 container 里,不做按钮套按钮)。
fn project_tab_item<'a>(
    item: ProjectTabItem,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let ProjectTabItem {
        id,
        name,
        dot,
        active,
        close_hover_t,
        title_hover_t,
        show_tooltip,
    } = item;
    // 页签背景圆角半径参考 Dozer 按钮(圆角正方形)的边长 `sq`,但实际背景高
    // 用更高的 `tab_h`——页签贴底(见 `project_tabs_row` 的 `align_y(End)`)、
    // 底部留白必须是 0,可 Dozer 按钮在顶栏里是居中的,顶部留白
    // `(top_bar_height-sq)/2` 不为 0;要让页签顶边跟 Dozer 按钮背景顶边对齐,
    // 页签背景就不能也用 `sq` 这个高度贴底(那样顶边会比 Dozer 的更低),
    // 必须把高度补到 `(top_bar_height+sq)/2`,贴底后顶部留白才恰好等于
    // Dozer 按钮那份 `(top_bar_height-sq)/2`。
    let sq = byteui::theme::icon_size::rail() + 14.0;
    let tab_h = (byteui::theme::geometry::top_bar_height() + sq) / 2.0;
    // 关闭按钮用与顶栏其它图标按钮(tab 箭头 / 最大化)同尺寸的方形命中区。
    let close_sz = byteui::theme::geometry::tab_button_size();
    // 组合 hover:鼠标悬停标题或关闭按钮任一,都应让胶囊背景浮现、× 显形。
    // 不能只依赖 select 按钮的 `button::Status::Hovered`——× 叠在 select 之上,
    // 悬停 × 时底层 select 拿不到 `Hovered`,胶囊会凭空消失。
    let hover = title_hover_t.max(close_hover_t).clamp(0.0, 1.0);
    let hovered = hover > 0.001;
    let mut label = row![]
        .spacing(4)
        .align_y(iced_widget::core::Alignment::Center);
    if let Some(color) = dot {
        label = label.push(byteui::feedback::status::dot(color));
    }
    label = label.push(
        text(name.clone())
            .font(top_bar_font())
            .size(byteui::theme::font::body())
            // 长标题不换行:iced `Text` 默认 `Wrapping::Word`(不是曾经误以为
            // 的 `None`),不显式关掉的话,标题区被压窄时会真的折成两行,而
            // 不是靠下面 `label` 的 `.clip(true)` 单行截断——这正是"tab 标题
            // 处理较长内容时不应换行"这条验收反馈的根因。
            .wrapping(iced_widget::core::text::Wrapping::None)
            .color(if active {
                // 选中态标题恒为金 `#F2D94E`(甲方动作专属色)。
                byteui::theme::color::current().gold
            } else {
                // 未选中态:静止 DIM,hover 时平滑过渡到金(见 `ProjectTabItem`)。
                byteui::theme::color::mix(
                    byteui::theme::color::current().dim,
                    byteui::theme::color::current().gold,
                    title_hover_t,
                )
            }),
    );
    // 标签行撑满并裁剪:页签被 `FillPortion` 压窄时长名在此截断(Chrome 式
    // 无限收窄),不会把关闭按钮挤出去。
    // `height(Fill)` + `align_y(Center)` 缺一不可:`button` 的布局只加
    // padding、不回收多余竖向空间(iced_widget::button::layout 用
    // `layout::padded`,内容按 padding 定位后剩余空间原样留在下方),内层
    // `row` 的 `align_y(Center)` 因此形同虚设——必须让这层 `container` 撑满
    // 按钮内容区、自己吃掉那截空间才能真正居中,否则页签文字贴顶,与
    // `main.rs::center_traffic_lights` 摆在顶栏正中的交通灯对不齐。
    let label = container(label.align_y(iced_widget::core::Alignment::Center))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(iced_widget::core::Alignment::Center)
        // 右侧留白给叠在页签之上的关闭按钮:长名在此截断,不会跑到 × 底下。
        // 左侧留白是这里单独加的,不是靠下面 `tab_row` 的外层 padding——
        // `capsule`(悬停胶囊背景)和这层 `label` 是 `stack!` 里的平级层,共用
        // `tab_row` 那份外层 padding 定的同一个起点,只调外层 padding 只会让
        // 胶囊和文字**一起**往右挪,两者间距不变;点点因此贴着胶囊圆角左缘
        // (验收反馈截图)。真正拉开点点与胶囊边缘间距,得单独加在 `label`
        // 自己的 padding 上。
        .padding(Padding {
            right: close_sz + 4.0,
            left: 6.0,
            ..Padding::ZERO
        })
        .clip(true);

    // 选中/关闭的接线逻辑收在 `tabs::tab_core`(2026-08-12 抽取)——mousedown
    // 即选中+备拖、关闭按钮仅悬停时可点这两条规则只在一处维护。`hovered`
    // 已经在上方算好(`let hovered = hover > 0.001;`),就是原来关闭按钮挂
    // `on_press` 的判定条件,直接复用。宽高原来靠 `MouseArea` 里的 `container`
    // 撑(Fill + Fixed(tab_h)),`MouseArea` 自身不认宽高,照抄内容尺寸。
    let close_base = byteui::theme::color::mix(
        byteui::theme::color::current().dim,
        byteui::theme::color::current().gold,
        close_hover_t,
    );
    let close_color = Color {
        a: hover,
        ..close_base
    };
    let (select, close) = tabs::tab_core(tabs::TabCoreArgs {
        content: container(label)
            .width(Length::Fill)
            .height(Length::Fixed(tab_h))
            .into(),
        close_sz,
        close_color,
        close_interactive: hovered,
        on_select: Message::ProjectTabSwitch(id),
        on_close: Message::ProjectTabClose(id),
        on_select_hover: move |hovered| Message::Hover(HoverId::ProjectTabItem(id), hovered),
        on_close_hover: move |hovered| Message::Hover(HoverId::ProjectTabClose(id), hovered),
    });

    // 页签主体(select)为底层、关闭按钮为上层叠在其右:关闭按钮视觉上落在
    // 页签背景里,而非独立的相邻按钮。两层都 `Fill` 撑满整条顶栏高,select
    // 用容器垂直居中、close 用容器靠右居中;横向内缩 14。
    let select_layer = container(select)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(iced_widget::core::alignment::Vertical::Center);
    let close_layer = container(close)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(iced_widget::core::alignment::Horizontal::Right)
        .align_y(iced_widget::core::alignment::Vertical::Center);
    // 悬停胶囊:与 select 按钮同高同圆角、铺满整片页签(含右缘 × 区),由组合
    // hover 进度驱动透明度——只在悬停页签时浮现,且 × 落在其内部。选中态已有
    // 实底背景(TAB_ACTIVE_BG),不再叠胶囊。
    let capsule = container(iced_widget::space::Space::new())
        .width(Length::Fill)
        .height(Length::Fixed(tab_h))
        .align_y(iced_widget::core::alignment::Vertical::Center)
        .style(move |_t: &iced_widget::Theme| container::Style {
            background: if !active && hover > 0.0 {
                Some(
                    Color {
                        a: hover,
                        ..byteui::theme::color::current().tab_hover
                    }
                    .into(),
                )
            } else {
                None
            },
            border: if !active && hover > 0.0 {
                Border {
                    radius: 8.0.into(),
                    ..Border::default()
                }
            } else {
                Border::default()
            },
            ..container::Style::default()
        });
    let capsule_layer = container(capsule)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(iced_widget::core::alignment::Vertical::Center);
    let tab_row = container(stack![capsule_layer, select_layer, close_layer])
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(Padding {
            top: 0.0,
            right: 8.0,
            bottom: 0.0,
            left: 12.0,
        });

    // 激活态:实底背景(左上/右上圆角) + 底部 1px 强调线
    // (`#dcc9a3` = `TAB_ACTIVE_BORDER`),不要外边框;未激活态:无背景、无边框
    // (仅 hover 时画胶囊,见上)。强调线用 `stack!` 叠在 `tab_row` 之上(贴底
    // 对齐),不能用 `column!` 把它当 `tab_row` 的兄弟项——`column!` 会从
    // `tab_row` 的 `Fill` 高度里瓜分掉这 1px,导致选中页签的 `select`
    // 按钮比未选中页签矮 1px,标题文字的居中基准跟着偏,与未选中页签的
    // 标题对不上(貌似"没对齐"的根因)。`stack!` 的每一层都吃满同一块
    // 区域,不会互相抢空间。
    let inner = if active {
        container(stack![
            tab_row,
            container(
                container(iced_widget::space::Space::new())
                    .width(Length::Fill)
                    .height(Length::Fixed(1.0))
                    .style(|_t: &iced_widget::Theme| container::Style {
                        background: Some(byteui::theme::color::current().tab_active_border.into()),
                        ..container::Style::default()
                    }),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(iced_widget::core::alignment::Vertical::Bottom),
        ])
        .width(Length::Fill)
        .height(Length::Fill)
    } else {
        tab_row
    };

    // 背景高 `tab_h`(见上,比 `sq` 高),贴底放进 `project_tabs_row` 的行里后
    // 顶部留白与 Dozer 按钮背景顶部留白相等,视觉上两者顶边对齐,底部则贴到
    // 顶栏下沿(页签式,与内容区无缝衔接)。未激活态同样高 `tab_h`、无背景;
    // 这里的 `align_y` 对贴底本身不起作用(那层在 `project_tabs_row` 的
    // `container(...).align_y(End)` 完成),留着只是 iced `container` 布局
    // 惯例、无空间可分配时是无操作。
    let el: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> = container(inner)
        .height(Length::Fixed(tab_h))
        .width(Length::Fill)
        .align_y(iced_widget::core::alignment::Vertical::Center)
        .clip(true)
        .style(move |_t: &iced_widget::Theme| {
            if active {
                container::Style {
                    background: Some(byteui::theme::color::current().tab_active_bg.into()),
                    // 仅左上/右上圆角,底部 1px 强调线由 inner 承载(见上)。
                    border: Border {
                        radius: Radius {
                            top_left: 8.0,
                            top_right: 8.0,
                            ..Radius::default()
                        },
                        ..Border::default()
                    },
                    ..container::Style::default()
                }
            } else {
                container::Style::default()
            }
        })
        .into();
    // 顶栏页签在屏幕顶部,tooltip 用 `Bottom` 弹在页签下方,免出屏。仅当
    // 悬停满 2s(`show_tooltip`)才显示标题全称。
    controlled_tooltip(el, name, tooltip::Position::Bottom, show_tooltip)
}

/// 一个项目页签的后台活动指示点:取该项目所有**存活**会话里最值得关注的
/// 那个状态。返回状态点颜色;`None` = 没有存活会话,不画点。
fn project_tab_dot(ws: &Workspace) -> Option<Color> {
    let alive: Vec<(AgentState, AgentKind)> = ws
        .tabs
        .iter()
        .filter(|t| t.alive)
        .map(|t| (t.agent_state, t.agent))
        .collect();
    project_dot(&alive)
}

#[cfg(test)]
mod tests {
    #[test]
    fn daemon_badge_hidden_when_daemon_is_available() {
        assert_eq!(daemon_badge(None, false, None, "en"), None);
    }

    #[test]
    fn daemon_badge_shows_label_and_detail_when_unavailable() {
        use crate::app::DaemonUnavailable;
        assert_eq!(
            daemon_badge(Some(&DaemonUnavailable::Stopped), false, None, "zh-CN"),
            Some((
                "dozerd 不可用".to_string(),
                "dozerd 已停止,部分功能不可用".to_string()
            ))
        );
        assert_eq!(
            daemon_badge(Some(&DaemonUnavailable::Stopped), false, None, "en"),
            Some((
                "dozerd unavailable".to_string(),
                "dozerd is stopped; some features are unavailable".to_string()
            ))
        );
    }

    #[test]
    fn a_matching_fingerprint_silences_a_release_mismatch() {
        let skew = || {
            Some(ReleaseSkew {
                daemon: Some("0.5.1".into()),
                app: "0.5.2".into(),
            })
        };
        assert!(daemon_skew("abc", Some("abc"), skew()).is_none());
        assert!(daemon_skew("abc", Some("old"), skew()).is_some());
        assert!(daemon_skew("abc", Some("old"), None).is_some());
        // 旧守护进程没有指纹:按版本号。
        assert!(daemon_skew("abc", None, skew()).is_some());
        assert!(daemon_skew("abc", None, None).is_none());
    }

    #[test]
    fn daemon_badge_prompts_a_restart_when_the_daemon_is_outdated() {
        use crate::app::DaemonUnavailable;
        let (label, detail) = daemon_badge(None, true, None, "zh-CN").expect("过旧要显示徽标");
        assert_eq!(label, "需重启 dozerd");
        assert!(detail.contains("重启"), "{detail}");
        let (label, _) = daemon_badge(None, true, None, "en").unwrap();
        assert_eq!(label, "Restart dozerd");
        // 不可用优先:同时过旧时仍说"不可用"。
        assert_eq!(
            daemon_badge(Some(&DaemonUnavailable::Stopped), true, None, "en")
                .unwrap()
                .0,
            "dozerd unavailable"
        );
    }

    #[test]
    fn a_daemon_from_another_release_is_flagged_only_when_both_releases_are_known_to_matter() {
        let skew = |app: Option<&str>, daemon: Option<&str>| release_skew(app, daemon);
        // 同一版:没问题。
        assert_eq!(skew(Some("0.5.394"), Some("0.5.394")), None);
        // 守护进程落后(或超前):提示。
        assert_eq!(
            skew(Some("0.5.394"), Some("0.5.391")),
            Some(ReleaseSkew {
                daemon: Some("0.5.391".into()),
                app: "0.5.394".into()
            })
        );
        // 守护进程没报版本(比这个功能还旧):提示,版本写"未知"。
        assert_eq!(
            skew(Some("0.5.394"), None),
            Some(ReleaseSkew {
                daemon: None,
                app: "0.5.394".into()
            })
        );
        // GUI 自己不在 .app 里(开发构建):没有可比的发布版本,不提示。
        assert_eq!(skew(None, Some("0.5.391")), None);
        assert_eq!(skew(None, None), None);
    }

    #[test]
    fn daemon_badge_names_both_releases_when_the_daemon_is_behind() {
        let skew = ReleaseSkew {
            daemon: Some("0.5.391".into()),
            app: "0.5.394".into(),
        };
        let (label, detail) = daemon_badge(None, false, Some(&skew), "en").expect("徽标");
        assert_eq!(label, "Restart dozerd");
        assert!(
            detail.contains("0.5.391") && detail.contains("0.5.394"),
            "{detail}"
        );
        let (label, detail) = daemon_badge(None, false, Some(&skew), "zh-CN").unwrap();
        assert_eq!(label, "需重启 dozerd");
        assert!(
            detail.contains("0.5.391") && detail.contains("0.5.394"),
            "{detail}"
        );

        // 没报版本时写"未知",不留空。
        let unknown = ReleaseSkew {
            daemon: None,
            app: "0.5.394".into(),
        };
        let (_, detail) = daemon_badge(None, false, Some(&unknown), "en").unwrap();
        assert!(
            detail.contains("unknown") && detail.contains("0.5.394"),
            "{detail}"
        );
        let (_, detail) = daemon_badge(None, false, Some(&unknown), "zh-CN").unwrap();
        assert!(
            detail.contains("未知") && detail.contains("0.5.394"),
            "{detail}"
        );

        // 不可用优先于落后;"完全不认识 Hello 的旧守护进程"的老文案也优先于落后。
        use crate::app::DaemonUnavailable;
        assert_eq!(
            daemon_badge(Some(&DaemonUnavailable::Stopped), false, Some(&skew), "en")
                .unwrap()
                .0,
            "dozerd unavailable"
        );
        let (_, old_detail) = daemon_badge(None, true, Some(&skew), "en").unwrap();
        assert!(old_detail.contains("older than this app"), "{old_detail}");
    }

    #[test]
    fn daemon_badge_falls_back_when_the_detail_is_blank() {
        use crate::app::DaemonUnavailable;
        // 状态为"不可用"但没有文案:徽标仍要显示(状态本身是真的),详情给个兜底。
        assert_eq!(
            daemon_badge(
                Some(&DaemonUnavailable::StartupError("  ".into())),
                false,
                None,
                "zh-CN"
            ),
            Some(("dozerd 不可用".to_string(), "无法连接到 dozerd".to_string()))
        );
        // 启动失败附带的原始诊断详情原样显示,不翻译。
        assert_eq!(
            daemon_badge(
                Some(&DaemonUnavailable::StartupError("io error".into())),
                false,
                None,
                "zh-CN"
            ),
            Some(("dozerd 不可用".to_string(), "io error".to_string()))
        );
    }

    use super::*;

    fn project(id: i64, name: &str, updated_ms: u64) -> ProjectInfo {
        ProjectInfo {
            id,
            path: format!("/tmp/{name}"),
            name: name.to_string(),
            last_active_ms: updated_ms,
            created_ms: updated_ms,
            updated_ms,
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn project_add_menu_items_excludes_already_open_projects() {
        let recent = [project(1, "a", 100), project(2, "b", 200)];
        let open: std::collections::HashSet<i64> = [2].into_iter().collect();
        let items = project_add_menu_items(&recent, &open, None, "en");
        let has_b = items.iter().any(|i| {
            matches!(
                i,
                crate::chrome::native_menu::Item::Entry {
                    msg: Message::ProjectSelect(2),
                    ..
                }
            )
        });
        assert!(!has_b, "已打开的项目不该出现在菜单里");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn project_add_menu_items_sorts_recent_projects_by_updated_ms_desc() {
        let recent = [project(1, "older", 100), project(2, "newer", 200)];
        let items = project_add_menu_items(&recent, &std::collections::HashSet::new(), None, "en");
        let msg_at = |idx: usize| match &items[idx] {
            crate::chrome::native_menu::Item::Entry { msg, .. } => msg.clone(),
            crate::chrome::native_menu::Item::Separator => panic!("expected entry at {idx}"),
        };
        assert!(matches!(msg_at(0), Message::ProjectSelect(2)));
        assert!(matches!(msg_at(1), Message::ProjectSelect(1)));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn project_add_menu_items_always_ends_with_create_project_action() {
        let items = project_add_menu_items(&[], &std::collections::HashSet::new(), None, "en");
        assert!(matches!(
            items.last(),
            Some(crate::chrome::native_menu::Item::Entry {
                msg: Message::ProjectCreateOpen,
                ..
            })
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn project_add_menu_items_no_separator_when_no_recent_projects() {
        let items = project_add_menu_items(&[], &std::collections::HashSet::new(), None, "en");
        assert_eq!(
            items.len(),
            2,
            "没有最近项目时不该有多余的分隔线,只剩打开项目/创建项目两项"
        );
    }

    /// 当前激活页签要置顶出现在菜单里,且带选中态(cream 文字 + 前置 `>`
    /// chevron,与终端 tab 溢出菜单同口径);它虽是已打开项目,不受
    /// "排除已打开项目"过滤影响。激活项不在 `recent_projects` 里时不画。
    #[cfg(target_os = "macos")]
    #[test]
    fn project_add_menu_items_pins_active_project_first_with_selected_mark() {
        use byteui::interaction::icons::IconKind;

        let recent = [project(1, "a", 100), project(2, "b", 200)];
        // 激活项 id=2 同时也在 open 集合里——正是真实场景(激活页签必然已开)。
        let open: std::collections::HashSet<i64> = [1, 2].into_iter().collect();
        let items = project_add_menu_items(&recent, &open, Some(2), "en");
        let (Some(first), Some(second)) = (items.first(), items.get(1)) else {
            panic!("菜单至少应有激活项 + 打开项目两项");
        };
        match first {
            crate::chrome::native_menu::Item::Entry {
                icon,
                icon_color,
                label,
                color,
                msg,
                ..
            } => {
                assert_eq!(*icon, Some(IconKind::ChevronRight), "选中行要带 `>`");
                assert_eq!(*icon_color, Some(byteui::theme::color::current().cream));
                assert_eq!(label, "b");
                assert_eq!(*color, byteui::theme::color::current().cream);
                assert!(matches!(msg, Message::ProjectSelect(2)));
            }
            _ => panic!("第一项应是激活项目 entry"),
        }
        // 打开项目/创建项目仍垫底,激活项不挤掉它们。
        assert!(matches!(
            second,
            crate::chrome::native_menu::Item::Separator
        ));

        // 激活 id 不在 recent_projects 里:不画选中项,菜单回到原样。
        let items = project_add_menu_items(&recent, &open, Some(99), "en");
        assert!(
            items.iter().all(|i| !matches!(
                i,
                crate::chrome::native_menu::Item::Entry {
                    icon: Some(IconKind::ChevronRight),
                    ..
                }
            )),
            "查不到名字时不应画选中项"
        );
    }
}
