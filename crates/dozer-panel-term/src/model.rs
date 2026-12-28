// crates/dozer-panel-term/src/model.rs
//! TerminalModel：headless 终端状态机（P1c T4）。
//!
//! 包装 `alacritty_terminal` 的 VTE 解析器与 `Term` 网格状态，向渲染层
//! （T5）暴露一份纯数据快照（`Cell` 网格 + 光标位置），不依赖 iced，避免
//! 渲染 crate 反向渗入本模块。

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor, Processor, Rgb};
use byteui::theme::color::ColorScheme;
use std::cell::RefCell;
use std::rc::Rc;

/// ANSI 16 色的深色主题 RGB 表，下标与 `NamedColor` 的判别值（0..=15）
/// 一致：Black/Red/Green/Yellow/Blue/Magenta/Cyan/White，随后是对应的
/// Bright 变体。
const ANSI16_DARK: [(u8, u8, u8); 16] = [
    (0x0a, 0x0e, 0x16), // Black
    (0xFF, 0x6E, 0x6E), // Red
    (0x1A, 0xD5, 0x85), // Green
    (0xF2, 0xD9, 0x4E), // Yellow
    (0x95, 0x80, 0xFF), // Blue
    (0xFF, 0x3D, 0xCC), // Magenta
    (0x47, 0xDE, 0xF0), // Cyan
    (0xFF, 0xE5, 0xB4), // White
    (0x6B, 0x7F, 0x8F), // BrightBlack
    (0xFF, 0x8E, 0x8E), // BrightRed
    (0x4A, 0xE5, 0xA5), // BrightGreen
    (0xFF, 0xF3, 0xB0), // BrightYellow
    (0xB5, 0xA5, 0xFF), // BrightBlue
    (0xFF, 0x6D, 0xDC), // BrightMagenta
    (0x87, 0xEE, 0xF8), // BrightCyan
    (0xFF, 0xF5, 0xD4), // BrightWhite
];

/// ANSI 16 色的浅色主题 RGB 表，逐项对应 `design/浅色配色表.html` 的终端
/// 色板表。下标含义同 `ANSI16_DARK`。
const ANSI16_LIGHT: [(u8, u8, u8); 16] = [
    (0xfe, 0xf2, 0xe4), // Black ≈ term_bg
    (0xd1, 0x48, 0x3f), // Red
    (0x12, 0x8f, 0x5a), // Green
    (0xc9, 0xa2, 0x27), // Yellow(浅色版不再与 gold 同值)
    (0x6a, 0x4f, 0xdb), // Blue(实为紫色调)
    (0xc7, 0x1f, 0xa0), // Magenta
    (0x0e, 0x8a, 0x9e), // Cyan
    (0x16, 0x23, 0x2e), // White == ink
    (0x8b, 0x98, 0xa2), // BrightBlack
    (0xe5, 0x45, 0x3a), // BrightRed
    (0x0f, 0xa9, 0x68), // BrightGreen
    (0x8a, 0x7a, 0x12), // BrightYellow(刻意区别于 gold)
    (0x7c, 0x5c, 0xe8), // BrightBlue
    (0xd8, 0x2b, 0xb0), // BrightMagenta
    (0x0a, 0xa0, 0xb8), // BrightCyan
    (0x0b, 0x13, 0x1a), // BrightWhite
];

/// 默认前景色（无显式 SGR 时的字符颜色），深色版数值。
const DEFAULT_FG_DARK: (u8, u8, u8) = (0x9A, 0xB4, 0xC4);
/// 默认前景色，浅色版数值（== 语义色板 `body`）。
const DEFAULT_FG_LIGHT: (u8, u8, u8) = (0x36, 0x42, 0x4e);

fn default_fg_for(scheme: ColorScheme) -> (u8, u8, u8) {
    match scheme {
        ColorScheme::Dark => DEFAULT_FG_DARK,
        ColorScheme::Light => DEFAULT_FG_LIGHT,
    }
}

fn ansi16_for(scheme: ColorScheme) -> &'static [(u8, u8, u8); 16] {
    match scheme {
        ColorScheme::Dark => &ANSI16_DARK,
        ColorScheme::Light => &ANSI16_LIGHT,
    }
}

/// 当前生效的 ANSI16 表：随 `byteui::theme::color::current_scheme()`
/// 切换，不需要重开终端。
fn ansi16() -> &'static [(u8, u8, u8); 16] {
    ansi16_for(byteui::theme::color::current_scheme())
}

fn default_fg() -> (u8, u8, u8) {
    default_fg_for(byteui::theme::color::current_scheme())
}

/// 终端默认前景色（无显式 SGR 时的字符颜色）。供预览编辑器把语法高亮
/// token 锚定到终端同款观感时取用（见 `preview::dozer_syntax_theme`）。
pub fn default_fg_rgb() -> (u8, u8, u8) {
    default_fg()
}

/// 指定配色方案下的 ANSI 16 色第 `idx` 项（`0..16`，下标即 `NamedColor`）。
/// 越界返回 `None`。老 iced 语法高亮主题退役后,仅剩本模块测试在用。
#[cfg(test)]
pub(crate) fn ansi16_color_for(scheme: ColorScheme, idx: usize) -> Option<(u8, u8, u8)> {
    ansi16_for(scheme).get(idx).copied()
}

/// 渲染层唯一数据源：一个终端网格格子。刻意只含原始值（`char`/`(u8,u8,u8)`），
/// 不引入 `iced::Color`，保持本模块可在无渲染依赖下单测。
#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    pub ch: char,
    pub fg: (u8, u8, u8),
    pub bg: Option<(u8, u8, u8)>,
    pub bold: bool,
    /// 宽字符（CJK 等）本体格：占两列，渲染层应给它 2 格宽的绘制盒。
    pub wide: bool,
    /// 宽字符的第二格（占位符）：渲染层应跳过，不产生任何字形。
    pub spacer: bool,
    /// 处于鼠标选区内：渲染层画选区底色。
    pub selected: bool,
    /// 反相显示（`CSI 7m`/`27m`，DECSCNM 之外最常见的用法是全屏重绘型
    /// TUI 自己在文本里画"假光标"——见 `cursor_visible` 文档 CodeBuddy
    /// CLI 的例子）。`fg`/`bg` 这里仍是原始未交换的值,交没交换由渲染层
    /// 按这个标记决定,模型层不假设渲染层的默认背景色是什么。
    pub inverse: bool,
}

/// `Term::new`/`Term::resize` 需要的最小尺寸描述。滚屏历史（scrollback）
/// 不走这里——由 `Config::default()` 的 `scrolling_history`（10000 行）
/// 决定；`total_lines` 与 alacritty 自身的 `SizeInfo` 一致，等于可视行数。
#[derive(Clone, Copy)]
struct TermSize {
    columns: usize,
    screen_lines: usize,
}

impl Dimensions for TermSize {
    fn total_lines(&self) -> usize {
        self.screen_lines
    }

    fn screen_lines(&self) -> usize {
        self.screen_lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

/// ANSI 16 色（`NamedColor`）→ 主题 RGB。`Background` 按规格无主题色，
/// 返回 `None`（由背景色分支处理成"透明/继承面板底色"）；其余具名色
/// （Cursor/Dim*/BrightForeground 等）主题未定义，退回默认前景色。
fn named_color_rgb(
    name: NamedColor,
    table: &[(u8, u8, u8); 16],
    dfg: (u8, u8, u8),
) -> Option<(u8, u8, u8)> {
    let idx = name as usize;
    if idx < table.len() {
        return Some(table[idx]);
    }
    match name {
        NamedColor::Background => None,
        _ => Some(dfg),
    }
}

/// ANSI-256 索引色 → RGB：0..16 复用 16 色主题表；16..232 是标准 xterm
/// 6x6x6 色立方；232..256 是灰阶渐变。P1c 范围内的 ANSI 转义序列不会
/// 触发这一段，仅为完整性保留标准 xterm 映射。
fn indexed_to_rgb(idx: u8, table: &[(u8, u8, u8); 16]) -> (u8, u8, u8) {
    match idx {
        0..=15 => table[idx as usize],
        16..=231 => {
            let i = idx - 16;
            let r = i / 36;
            let g = (i % 36) / 6;
            let b = i % 6;
            let scale = |c: u8| if c == 0 { 0 } else { 55 + c * 40 };
            (scale(r), scale(g), scale(b))
        }
        232..=255 => {
            let level = 8 + (idx - 232) * 10;
            (level, level, level)
        }
    }
}

fn fg_to_rgb(color: AnsiColor, table: &[(u8, u8, u8); 16], dfg: (u8, u8, u8)) -> (u8, u8, u8) {
    match color {
        AnsiColor::Named(name) => named_color_rgb(name, table, dfg).unwrap_or(dfg),
        AnsiColor::Spec(rgb) => (rgb.r, rgb.g, rgb.b),
        AnsiColor::Indexed(idx) => indexed_to_rgb(idx, table),
    }
}

fn bg_to_rgb(
    color: AnsiColor,
    table: &[(u8, u8, u8); 16],
    dfg: (u8, u8, u8),
) -> Option<(u8, u8, u8)> {
    match color {
        AnsiColor::Named(name) => named_color_rgb(name, table, dfg),
        AnsiColor::Spec(rgb) => Some((rgb.r, rgb.g, rgb.b)),
        AnsiColor::Indexed(idx) => Some(indexed_to_rgb(idx, table)),
    }
}

#[derive(Default)]
struct PtyResponsesInner {
    buf: Vec<u8>,
    /// opencode 靠 OSC 10/11 查询探测终端真实前景/背景色决定自己的
    /// "system" 主题——实测 PTY 抓包：无人应答时它固定退回硬编码深色
    /// 主题。默认关闭，仅在会话 `agent == AgentKind::Opencode` 时开启
    /// （见 `workspace.rs` 的 `TerminalModel::new` 调用点），避免对没有
    /// 这个问题的其它 agent 引入不必要的行为变化。
    answer_dynamic_color: bool,
}

/// 收集 `Term` 解析过程中生成的 PTY 回写应答（`Event::PtyWrite`）：
/// DSR 光标位置（CSI 6n）、DA 设备属性（CSI c）、DECRPM 模式查询等。
/// atuin/ink（claude）等 TUI 依赖这些应答；此前用 `VoidListener` 全部
/// 丢弃，导致这类程序探测超时/行为异常。
#[derive(Default, Clone)]
struct PtyResponses(Rc<RefCell<PtyResponsesInner>>);

/// `Event::ColorRequest` 里 alacritty 已经解析好的目标色号——只识别 OSC
/// 10（前景）/11（背景），其余（光标色 OSC 12、调色板 0-15 动态查询）
/// 不在 opencode 实测会用到的范围内，忽略。
fn dynamic_color_rgb(index: usize) -> Option<(u8, u8, u8)> {
    if index == NamedColor::Foreground as usize {
        Some(default_fg_rgb())
    } else if index == NamedColor::Background as usize {
        let term_bg = byteui::theme::color::current().term_bg;
        let [r, g, b, _] = term_bg.into_rgba8();
        Some((r, g, b))
    } else {
        None
    }
}

impl EventListener for PtyResponses {
    fn send_event(&self, event: Event) {
        let mut inner = self.0.borrow_mut();
        match event {
            Event::PtyWrite(text) => inner.buf.extend_from_slice(text.as_bytes()),
            Event::ColorRequest(index, formatter) if inner.answer_dynamic_color => {
                if let Some((r, g, b)) = dynamic_color_rgb(index) {
                    let reply = formatter(Rgb { r, g, b });
                    inner.buf.extend_from_slice(reply.as_bytes());
                }
            }
            _ => {}
        }
    }
}

/// `visible_lines` 的构建缓存：配色方案 + 网格快照。方案随缓存一起记，
/// 因为切浅/深主题不经任何 terminal mutator，只有靠它判断缓存是否失效。
type LinesCache = Option<(ColorScheme, Rc<Vec<Vec<Cell>>>)>;

/// headless 终端状态机：字节流喂给 VTE 解析器，驱动 `alacritty_terminal`
/// 的 `Term` 网格状态；对外只暴露只读快照（`visible_lines`/`cursor`）。
pub struct TerminalModel {
    term: Term<PtyResponses>,
    parser: Processor,
    /// 与 `term` 内 listener 共享同一块缓冲，`feed` 后取走。
    responses: PtyResponses,
    /// 上次 `visible_lines()` 的构建结果；`None` = 脏（需要重建）。用 `Rc`
    /// 是为了 `visible_lines(&self)` 干净时能零拷贝返回一份共享句柄，
    /// 不破坏 `TermCanvas` 对模型的不可变借用（`draw` 只能拿到 `&self`）。
    cache: RefCell<LinesCache>,
}

impl TerminalModel {
    /// 新建一个 `cols` x `rows` 的终端。
    pub fn new(cols: u16, rows: u16) -> Self {
        let size = TermSize {
            columns: cols as usize,
            screen_lines: rows as usize,
        };
        let responses = PtyResponses::default();
        let term = Term::new(Config::default(), &size, responses.clone());
        Self {
            term,
            parser: Processor::new(),
            responses,
            cache: RefCell::new(None),
        }
    }

    /// 把字节流喂给 VTE 解析器，解析结果直接落到 `Term` 的网格状态上。
    ///
    /// 返回本次解析生成的 PTY 回写应答（设备查询的响应字节）。调用方
    /// 决定去向：实时输出 → 写回 daemon；快照回放 → 丢弃（重放历史里的
    /// 查询不能补发陈旧应答）。
    #[must_use = "PTY 应答字节需要显式处理：实时输出写回 daemon，快照回放丢弃"]
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        *self.cache.borrow_mut() = None;
        // `Processor::advance` 需要同时可变借用 parser 与 term；先解构再
        // 分别取字段引用，避免对 `self` 的双重可变借用。
        let Self { term, parser, .. } = self;
        parser.advance(term, bytes);
        std::mem::take(&mut self.responses.0.borrow_mut().buf)
    }

    /// 是否回应 OSC 10/11 前景/背景色查询（见 [`dynamic_color_rgb`]）。
    /// 只应该对 `agent == AgentKind::Opencode` 的会话开启。
    pub fn set_answer_dynamic_color(&mut self, enabled: bool) {
        self.responses.0.borrow_mut().answer_dynamic_color = enabled;
    }

    /// 调整终端尺寸，尽量保留既有内容（委托给 `Term::resize` 的重排逻辑）。
    pub fn resize(&mut self, cols: u16, rows: u16) {
        *self.cache.borrow_mut() = None;
        let size = TermSize {
            columns: cols as usize,
            screen_lines: rows as usize,
        };
        self.term.resize(size);
    }

    /// 向历史方向（正数）或活动区方向（负数）滚动视口 `delta` 行；
    /// 越界由 alacritty 自动钳制在 `[0, history_len]`。
    pub fn scroll_display(&mut self, delta: i32) {
        *self.cache.borrow_mut() = None;
        self.term.scroll_display(Scroll::Delta(delta));
    }

    /// 回到活动区底部（`display_offset` 归零）。
    pub fn scroll_to_bottom(&mut self) {
        *self.cache.borrow_mut() = None;
        self.term.scroll_display(Scroll::Bottom);
    }

    /// 当前视口相对活动区底部上移的行数；0 = 正在看实时输出。
    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    /// 当前网格尺寸 `(cols, rows)`（渲染层做像素 → 格坐标换算用）。
    pub fn grid_dims(&self) -> (usize, usize) {
        let grid = self.term.grid();
        (grid.columns(), grid.screen_lines())
    }

    /// 滚屏历史当前实际行数（随输出增长，上限 `scrolling_history`）。
    pub fn history_len(&self) -> usize {
        let grid = self.term.grid();
        grid.total_lines() - grid.screen_lines()
    }

    /// 视口坐标 `(col, row)` + display offset → 网格坐标。
    fn viewport_to_point(&self, col: usize, row: usize) -> Point {
        let offset = self.term.grid().display_offset() as i32;
        Point::new(Line(row as i32 - offset), Column(col))
    }

    /// 鼠标按下：在 `(col, row)`（视口坐标）起一个新的简单选区。
    /// `right_half` 表示按点落在格子的右半（决定选区端点贴哪一侧）。
    pub fn selection_start(&mut self, col: usize, row: usize, right_half: bool) {
        *self.cache.borrow_mut() = None;
        let point = self.viewport_to_point(col, row);
        let side = if right_half { Side::Right } else { Side::Left };
        self.term.selection = Some(Selection::new(SelectionType::Simple, point, side));
    }

    /// 鼠标拖拽：把选区末端拖到 `(col, row)`（视口坐标）。
    pub fn selection_update(&mut self, col: usize, row: usize, right_half: bool) {
        *self.cache.borrow_mut() = None;
        let point = self.viewport_to_point(col, row);
        let side = if right_half { Side::Right } else { Side::Left };
        if let Some(selection) = &mut self.term.selection {
            selection.update(point, side);
        }
    }

    /// 当前选区文本（跨行以 `\n` 连接）；无选区/空选区返回 `None`。
    pub fn selection_text(&self) -> Option<String> {
        self.term.selection_to_string().filter(|s| !s.is_empty())
    }

    /// 清除选区。
    pub fn selection_clear(&mut self) {
        *self.cache.borrow_mut() = None;
        self.term.selection = None;
    }

    /// 可视网格快照，逐行逐格返回（已计入 `display_offset`——回看历史时
    /// 返回的就是屏幕上应显示的行）。宽字符的 spacer 格 `ch` 置为空格。
    pub fn visible_lines(&self) -> Rc<Vec<Vec<Cell>>> {
        let scheme = byteui::theme::color::current_scheme();
        if let Some((cached_scheme, cached)) = &*self.cache.borrow()
            && *cached_scheme == scheme
        {
            return Rc::clone(cached);
        }
        let grid = self.term.grid();
        let cols = grid.columns();
        let rows = grid.screen_lines();
        let offset = grid.display_offset() as i32;
        let selection = self
            .term
            .selection
            .as_ref()
            .and_then(|s| s.to_range(&self.term));
        let table = ansi16();
        let dfg = default_fg();

        let built: Vec<Vec<Cell>> = (0..rows)
            .map(|row| {
                // 视口第 `row` 行对应网格 `Line(row - offset)`：负值索引
                // 进入滚屏历史（alacritty 的 `Index<Line>` 原生支持）。
                let grid_line = Line(row as i32 - offset);
                let line = &grid[grid_line];
                (0..cols)
                    .map(|col| {
                        let cell = &line[Column(col)];
                        let spacer = cell.flags.contains(Flags::WIDE_CHAR_SPACER);
                        Cell {
                            // alacritty 把 '\t' 存进制表位起始格;字体没有它的字形(画出来是缺字方块),
                            // 对渲染来说制表位就是空白。复制走 `selection_to_string`,不受影响。
                            ch: if spacer || cell.c == '\t' {
                                ' '
                            } else {
                                cell.c
                            },
                            fg: fg_to_rgb(cell.fg, table, dfg),
                            bg: bg_to_rgb(cell.bg, table, dfg),
                            bold: cell.flags.contains(Flags::BOLD),
                            wide: cell.flags.contains(Flags::WIDE_CHAR),
                            spacer,
                            selected: selection
                                .is_some_and(|r| r.contains(Point::new(grid_line, Column(col)))),
                            inverse: cell.flags.contains(Flags::INVERSE),
                        }
                    })
                    .collect()
            })
            .collect();

        let shared = Rc::new(built);
        *self.cache.borrow_mut() = Some((scheme, Rc::clone(&shared)));
        shared
    }

    /// 光标位置 `(col, row)`，row 为可视行号（无 scrollback，因此等于
    /// `Term` 内部 `Line` 的原始值）。
    pub fn cursor(&self) -> (usize, usize) {
        let point = self.term.grid().cursor.point;
        (point.column.0, point.line.0 as usize)
    }

    /// 是否在备用屏幕（vim、top、less 等全屏程序）。
    pub fn alt_screen(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    /// 活动屏幕光标行的（光标前文本, 光标起到行尾去掉尾部空白的文本）。
    /// 按活动区取行，不受回滚视图影响。
    pub fn cursor_line(&self) -> (String, String) {
        let grid = self.term.grid();
        let cursor = grid.cursor.point;
        let row = &grid[cursor.line];
        let text = |columns: std::ops::Range<usize>| -> String {
            columns
                .map(|column| &row[Column(column)])
                .filter(|cell| !cell.flags.contains(Flags::WIDE_CHAR_SPACER))
                .map(|cell| cell.c)
                .collect()
        };
        let before = text(0..cursor.column.0);
        let after = text(cursor.column.0..grid.columns());
        (before, after.trim_end().to_owned())
    }

    /// 真实终端光标是否可见（DECTCEM，`CSI ?25h` 开 / `CSI ?25l` 关）。
    /// 全屏重绘型 TUI（实测 CodeBuddy CLI 2.132.0）经常整段会话只在启动
    /// 时发一次 `?25l`、此后再也不发 `?25h`——它们自己在文本内容里用反相
    /// （`CSI 7m`/`CSI 27m`）画一个"假光标"字符，真实光标被晾在原地（每
    /// 帧一堆相对移动/清行序列扫过后落在的任意位置，跟视觉上的假光标毫
    /// 无关系）。`cursor()` 只读 `grid().cursor.point`、不看这个 mode，
    /// 于是会在这类 TUI 上把真实光标的陈旧坐标当成有效位置画出一个额外的
    /// 光标块——正是这次要修的 bug。对照实测：Claude Code 每轮重绘都以
    /// `?25h` 收尾，把真实光标移到正确位置后再显示，从不用反相假光标，
    /// 所以同样的绘制逻辑在它身上不出这个问题。
    pub fn cursor_visible(&self) -> bool {
        self.term.mode().contains(TermMode::SHOW_CURSOR)
    }

    /// 是否处于 application cursor mode（DECCKM，`CSI ?1h` 开启 /
    /// `CSI ?1l` 关闭）。shell 行编辑器（readline/zle 等）常用它来把方向
    /// 键从 CSI 序列（`\x1b[A`）切换成 SS3 序列（`\x1bOA`），
    /// `keymap::key_to_bytes` 据此决定发哪一种转义序列。
    pub fn app_cursor_mode(&self) -> bool {
        self.term.mode().contains(TermMode::APP_CURSOR)
    }

    /// 是否处于 bracketed paste mode（`CSI ?2004h/l`）。开启时粘贴文本
    /// 需用 `ESC[200~`/`ESC[201~` 包裹，vim/claude 等据此区分"粘贴"与
    /// "逐键输入"（避免自动缩进错乱、按键误触发）。
    pub fn bracketed_paste(&self) -> bool {
        self.term.mode().contains(TermMode::BRACKETED_PASTE)
    }

    /// 是否处于任意鼠标上报模式（`CSI ?1000/1002/1003h` 任一开启）。
    ///
    /// claude 等 TUI 进 alt screen 后没有真正的 scrollback 可回看（alt
    /// grid 的 history 容量恒为 0，这是 alacritty_terminal 的既定行为，
    /// 真实终端同样如此），于是自己开鼠标上报、靠接收滚轮转义序列在
    /// 应用内部实现"滚动"。此前本模块不查这个 mode，滚轮永远走本地
    /// `scroll_display`——在 alt screen 下这是滚不动的死路，表现为"无法
    /// 上下滚动"。开启时滚轮应编码成鼠标转义序列转发给前台程序，而不是
    /// 走本地 scrollback。
    pub fn mouse_report_mode(&self) -> bool {
        self.term.mode().intersects(TermMode::MOUSE_MODE)
    }

    /// 鼠标上报是否用 SGR 扩展格式（`CSI ?1006h`）。开启时坐标无单字节
    /// 数值上限；未开启则退回 legacy X10 编码（列/行数值需 +32 压进一个
    /// 字节，超宽终端会溢出，故封顶）。
    pub fn sgr_mouse(&self) -> bool {
        self.term.mode().contains(TermMode::SGR_MOUSE)
    }
}

/// `byteui::theme::color` 的当前配色方案是进程级共享 static，见
/// `byteui/src/theme/color.rs` 测试模块同名锁的注释。任何断言了具体主题
/// 色值的测试都要持有这把锁再跑——不止本文件内切主题的测试会碰它，
/// `term_view.rs` 里硬编码深色 RGB 的测试（`layout_runs` 经
/// `visible_lines()` 间接读 `current_scheme()`）也要用同一把锁串行化，
/// 否则 `cargo test` 默认多线程并行时会偶发读到另一个线程临时切换的浅色
/// 值而失败（2026-09 性能优化分支实测炸过一次，见 `sgr_red_foreground_is_mapped`
/// 的提交历史）。挪到模块级（而不是留在 `mod tests` 内）就是为了让
/// `term_view.rs` 的测试模块也能引用到。
#[cfg(test)]
pub(crate) static SCHEME_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn lock_scheme() -> std::sync::MutexGuard<'static, ()> {
    SCHEME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    #[test]
    fn cursor_line_and_alt_screen() {
        let mut t = TerminalModel::new(40, 5);
        let _ = t.feed(b"host$ ls\x1b[2D");
        assert_eq!(t.cursor_line(), ("host$ ".into(), "ls".into()));
        assert!(!t.alt_screen());
        let _ = t.feed("\r\n中文$ ".as_bytes());
        assert_eq!(t.cursor_line(), ("中文$ ".into(), String::new()));
        let _ = t.feed(b"\x1b[?1049h");
        assert!(t.alt_screen());
    }

    use super::*;

    fn line_text(cells: &[Cell]) -> String {
        cells
            .iter()
            .map(|c| c.ch)
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn mouse_report_mode_off_by_default() {
        let t = TerminalModel::new(40, 10);
        assert!(!t.mouse_report_mode());
        assert!(!t.sgr_mouse());
    }

    #[test]
    fn mouse_report_mode_on_after_claude_startup_sequence() {
        // claude 启动时实测发出的模式序列(节选,足以复现):进 alt screen +
        // 开三档鼠标上报(1000/1002/1003)+ SGR 扩展坐标(1006)。
        let mut t = TerminalModel::new(80, 24);
        let _ = t.feed(b"\x1b[?1049h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h");
        assert!(t.mouse_report_mode());
        assert!(t.sgr_mouse());
    }

    #[test]
    fn mouse_report_mode_reflects_disable() {
        let mut t = TerminalModel::new(40, 10);
        let _ = t.feed(b"\x1b[?1000h");
        assert!(t.mouse_report_mode());
        let _ = t.feed(b"\x1b[?1000l");
        assert!(!t.mouse_report_mode());
    }

    #[test]
    fn cursor_visible_on_by_default() {
        let t = TerminalModel::new(40, 10);
        assert!(t.cursor_visible());
    }

    #[test]
    fn cursor_visible_reflects_dectcem_hide_show() {
        let mut t = TerminalModel::new(40, 10);
        let _ = t.feed(b"\x1b[?25l");
        assert!(!t.cursor_visible());
        let _ = t.feed(b"\x1b[?25h");
        assert!(t.cursor_visible());
    }

    #[test]
    fn cursor_visible_stays_off_through_codebuddy_style_redraw() {
        // 实测 CodeBuddy CLI 2.132.0（pty 抓包）：启动时发一次 `?25l`，
        // 此后整段会话（含打字回显）再也不发 `?25h`——靠反相
        // （`CSI 7m`/`CSI 27m`）在文本里画自己的假光标。中间一大段相对
        // 光标移动 + 清行（`nA`/`2K`）是它的整帧重绘套路，节选自抓包，
        // 验证这些操作不会意外把 SHOW_CURSOR 拨回 true。
        let mut t = TerminalModel::new(100, 30);
        let _ = t.feed(b"\x1b[?25l\x1b[?25l");
        let _ = t.feed(
            b"\x1b[9A\r\x1b[2K\x1b[38;2;184;191;197m> \x1b[39mhello world\x1b[7m \x1b[27m\x1b[9B",
        );
        let _ = t.feed(
            b"\r\x1b[7A\r\x1b[2K  \x1b[38;2;184;191;197m\xe2\x86\x90 for agents\x1b[39m\x1b[7B",
        );
        assert!(!t.cursor_visible());
    }

    #[test]
    fn plain_text_lands_on_first_row() {
        let mut t = TerminalModel::new(40, 10);
        let _ = t.feed(b"hello dozer");
        assert_eq!(line_text(&t.visible_lines()[0]), "hello dozer");
        assert_eq!(t.cursor(), (11, 0));
    }

    #[test]
    fn newline_and_cr_move_cursor() {
        let mut t = TerminalModel::new(40, 10);
        let _ = t.feed(b"one\r\ntwo");
        let lines = t.visible_lines();
        assert_eq!(line_text(&lines[0]), "one");
        assert_eq!(line_text(&lines[1]), "two");
        assert_eq!(t.cursor(), (3, 1));
    }

    #[test]
    fn a_tab_is_rendered_as_blank_never_as_a_tab_glyph() {
        // alacritty 的 `put_tab` 会把 '\t' 存进制表位起始那一格(`cell.c = '\t'`)。
        // 字体里没有它的字形,直接画就是缺字方块:`ls` 用制表符对齐列,每个文件名后面
        // 都会多一个方块(最后一项后面没有)。渲染单元格里必须是空白。
        let mut t = TerminalModel::new(40, 4);
        let _ = t.feed(b"a\tb\tc");
        let row = &t.visible_lines()[0];
        assert_eq!(row[0].ch, 'a');
        assert!(
            row.iter().all(|c| c.ch != '\t'),
            "渲染行里不能残留制表符: {:?}",
            row.iter().map(|c| c.ch).collect::<String>()
        );
        assert_eq!(row[1].ch, ' ', "制表位起始格应是空白");
        assert!(row.iter().any(|c| c.ch == 'b') && row.iter().any(|c| c.ch == 'c'));
    }

    #[test]
    fn copying_a_selection_across_a_tab_still_goes_through_alacritty_text() {
        // 复制走 alacritty 自己的 `selection_to_string`,不读渲染单元格,
        // 所以把渲染单元格里的制表符换成空白不影响复制出的文本。
        let mut t = TerminalModel::new(40, 4);
        let _ = t.feed(b"ab\tcd");
        t.selection_start(0, 0, false);
        t.selection_update(39, 0, true);
        let copied = t.selection_text().unwrap_or_default();
        assert!(copied.contains("ab") && copied.contains("cd"), "{copied:?}");
    }

    #[test]
    fn sgr_red_foreground_is_mapped() {
        // 断言的是深色主题 RED,与切主题测试共享进程级 scheme,须加锁避免
        // 与后者并行时读到浅色版色值(2026-09 性能优化引入 Rc 缓存后实测
        // 出现过一次这种竞态)。
        let _guard = lock_scheme();
        let mut t = TerminalModel::new(40, 10);
        let _ = t.feed(b"\x1b[31mred\x1b[0m");
        let cell = &t.visible_lines()[0][0];
        assert_eq!(cell.ch, 'r');
        assert_eq!(cell.fg, (0xFF, 0x6E, 0x6E)); // ANSI 红 → 主题 RED
    }

    #[test]
    fn resize_keeps_content() {
        let mut t = TerminalModel::new(40, 10);
        let _ = t.feed(b"keepme");
        t.resize(60, 20);
        assert_eq!(line_text(&t.visible_lines()[0]), "keepme");
        assert_eq!(t.visible_lines().len(), 20);
    }

    #[test]
    fn utf8_cjk_occupies_two_columns() {
        let mut t = TerminalModel::new(40, 10);
        let _ = t.feed("你好".as_bytes());
        let l = &t.visible_lines()[0];
        assert_eq!(l[0].ch, '你');
        assert_eq!(l[2].ch, '好'); // 宽字符占两格，第 1 格为 spacer
        assert_eq!(t.cursor(), (4, 0));
    }

    #[test]
    fn drag_selection_extracts_text_and_marks_cells() {
        let mut t = TerminalModel::new(20, 5);
        let _ = t.feed(b"hello world");
        t.selection_start(0, 0, false);
        t.selection_update(4, 0, true); // 拖到第 5 格右半 → 含 'o'
        assert_eq!(t.selection_text().as_deref(), Some("hello"));

        let lines = t.visible_lines();
        assert!(lines[0][0].selected && lines[0][4].selected);
        assert!(!lines[0][5].selected, "空格在选区外");

        t.selection_clear();
        assert!(t.selection_text().is_none());
        assert!(!t.visible_lines()[0][0].selected);
    }

    #[test]
    fn click_without_drag_selects_nothing() {
        let mut t = TerminalModel::new(20, 5);
        let _ = t.feed(b"hello");
        t.selection_start(2, 0, false);
        assert!(t.selection_text().is_none(), "单击未拖拽不构成选区");
        assert!(!t.visible_lines()[0][2].selected);
    }

    #[test]
    fn selection_spans_multiple_rows() {
        let mut t = TerminalModel::new(10, 5);
        let _ = t.feed(b"aaa\r\nbbb");
        t.selection_start(0, 0, false);
        t.selection_update(2, 1, true);
        assert_eq!(t.selection_text().as_deref(), Some("aaa\nbbb"));
    }

    #[test]
    fn bracketed_paste_mode_toggles() {
        let mut t = TerminalModel::new(10, 5);
        assert!(!t.bracketed_paste());
        let _ = t.feed(b"\x1b[?2004h");
        assert!(t.bracketed_paste());
        let _ = t.feed(b"\x1b[?2004l");
        assert!(!t.bracketed_paste());
    }

    #[test]
    fn dsr_cursor_position_query_is_answered() {
        let mut t = TerminalModel::new(40, 10);
        let _ = t.feed(b"ab");
        // CSI 6n（DSR）：应用查询光标位置，终端必须应答 CSI row;col R
        // （1-based）。atuin/ink 等 TUI 靠它工作，无应答即超时报错。
        let resp = t.feed(b"\x1b[6n");
        assert_eq!(resp, b"\x1b[1;3R".to_vec());
    }

    #[test]
    fn plain_output_produces_no_pty_response() {
        let mut t = TerminalModel::new(40, 10);
        assert!(t.feed(b"hello").is_empty());
        assert!(t.feed("你好\r\n".as_bytes()).is_empty());
    }

    #[test]
    fn primary_device_attributes_query_is_answered() {
        let mut t = TerminalModel::new(40, 10);
        // CSI c（DA1）：很多 TUI 启动时探测终端型号，应答不能为空。
        let resp = t.feed(b"\x1b[c");
        assert!(
            resp.starts_with(b"\x1b[?"),
            "DA1 应答应为 CSI ? ... c，实际: {resp:?}"
        );
    }

    /// 造一个 10x5 终端并打印 l0..l19 共 20 行：屏幕剩 [l16..l19, 空]，
    /// 历史里应存下 l0..l15（16 行）。
    fn scrolled_term() -> TerminalModel {
        let mut t = TerminalModel::new(10, 5);
        for i in 0..20 {
            let _ = t.feed(format!("l{i}\r\n").as_bytes());
        }
        t
    }

    #[test]
    fn scroll_display_moves_viewport_into_history() {
        let mut t = scrolled_term();
        assert_eq!(t.display_offset(), 0);
        assert_eq!(line_text(&t.visible_lines()[0]), "l16");

        t.scroll_display(3);
        assert_eq!(t.display_offset(), 3);
        assert_eq!(line_text(&t.visible_lines()[0]), "l13");
        assert_eq!(t.visible_lines().len(), 5, "视口行数不因滚动改变");
    }

    #[test]
    fn scroll_display_clamps_to_history_len() {
        let mut t = scrolled_term();
        t.scroll_display(1000);
        assert_eq!(t.display_offset(), 16, "最多滚到历史顶部");
        assert_eq!(line_text(&t.visible_lines()[0]), "l0");
        assert_eq!(t.history_len(), 16);
    }

    #[test]
    fn scroll_to_bottom_resets_offset() {
        let mut t = scrolled_term();
        t.scroll_display(5);
        t.scroll_to_bottom();
        assert_eq!(t.display_offset(), 0);
        assert_eq!(line_text(&t.visible_lines()[0]), "l16");
    }

    #[test]
    fn new_output_keeps_scrolled_view_pinned() {
        let mut t = scrolled_term();
        t.scroll_display(3);
        let _ = t.feed(b"x\r\n");
        // alacritty 语义：回看时新输出把 offset 顶上去，视口内容不动。
        assert_eq!(t.display_offset(), 4);
        assert_eq!(line_text(&t.visible_lines()[0]), "l13");
    }

    #[test]
    fn cjk_cells_carry_wide_and_spacer_flags() {
        let mut t = TerminalModel::new(40, 10);
        let _ = t.feed("你a".as_bytes());
        let l = &t.visible_lines()[0];
        assert!(l[0].wide && !l[0].spacer, "宽字符本体格应标 wide");
        assert!(l[1].spacer, "宽字符第二格应标 spacer");
        assert_eq!(l[2].ch, 'a');
        assert!(!l[2].wide && !l[2].spacer, "普通格不应带宽字符标记");
    }

    #[test]
    fn decckm_toggles_app_cursor_mode() {
        let mut t = TerminalModel::new(40, 10);
        assert!(!t.app_cursor_mode());
        let _ = t.feed(b"\x1b[?1h");
        assert!(t.app_cursor_mode());
        let _ = t.feed(b"\x1b[?1l");
        assert!(!t.app_cursor_mode());
    }

    /// 防漂移锚：浅色 ANSI16 必须和 `design/浅色配色表.html` 的终端色板
    /// 表逐项一致，且切换随 `byteui::theme::color::current_scheme()`
    /// 立即生效，不需要重开终端。
    #[test]
    fn ansi16_color_reflects_light_scheme() {
        use byteui::theme::color::ColorScheme;
        let _guard = lock_scheme();
        byteui::theme::color::set_scheme(ColorScheme::Light);
        let light = |idx| ansi16_color_for(ColorScheme::Light, idx);
        assert_eq!(light(0), Some((0xfe, 0xf2, 0xe4))); // Black ≈ term_bg
        assert_eq!(light(1), Some((0xd1, 0x48, 0x3f))); // Red
        assert_eq!(light(3), Some((0xc9, 0xa2, 0x27))); // Yellow(浅色版不再与 gold 同值)
        byteui::theme::color::set_scheme(ColorScheme::Dark);
        assert_eq!(
            ansi16_color_for(ColorScheme::Dark, 0),
            Some((0x0a, 0x0e, 0x16))
        );
        // 全局方案切回深色后,`Light` 表本身不受影响——这正是"按方案取色"
        // 相比"读全局方案"的价值:两份表可以并存、各自可缓存。
        assert_eq!(light(0), Some((0xfe, 0xf2, 0xe4)));
    }

    #[test]
    fn default_fg_reflects_light_scheme() {
        let _guard = lock_scheme();
        byteui::theme::color::set_scheme(byteui::theme::color::ColorScheme::Light);
        assert_eq!(default_fg_rgb(), (0x36, 0x42, 0x4e));
        byteui::theme::color::set_scheme(byteui::theme::color::ColorScheme::Dark);
        assert_eq!(default_fg_rgb(), (0x9A, 0xB4, 0xC4));
    }

    /// `visible_lines` 的缓存按配色方案失效：切主题不经任何 terminal
    /// mutator，若缓存只按"脏/净"判断，切主题后终端会一直用旧色。这里
    /// 验证浅色主题的红与深色不同，且切回后能读到新值（不是陈旧缓存）。
    #[test]
    fn visible_lines_cache_recolors_after_scheme_switch() {
        let _guard = lock_scheme();
        byteui::theme::color::set_scheme(byteui::theme::color::ColorScheme::Dark);
        let mut t = TerminalModel::new(40, 10);
        let _ = t.feed(b"\x1b[31mred\x1b[0m");
        assert_eq!(t.visible_lines()[0][0].fg, (0xFF, 0x6E, 0x6E)); // 深色 RED

        byteui::theme::color::set_scheme(byteui::theme::color::ColorScheme::Light);
        assert_eq!(t.visible_lines()[0][0].fg, (0xd1, 0x48, 0x3f)); // 浅色 RED

        byteui::theme::color::set_scheme(byteui::theme::color::ColorScheme::Dark);
        assert_eq!(t.visible_lines()[0][0].fg, (0xFF, 0x6E, 0x6E));
    }

    /// opencode 靠 OSC 10/11 查询探测终端真实前景/背景色来决定自己的
    /// "system" 主题(实测 PTY 抓包确认);dozer 默认不回应任何会话的这类
    /// 查询,除非显式开启——避免误伤没有这个问题的其它 agent。
    #[test]
    fn dynamic_color_query_ignored_by_default() {
        let mut t = TerminalModel::new(40, 10);
        let responses = t.feed(b"\x1b]11;?\x07");
        assert!(responses.is_empty());
    }

    #[test]
    fn dynamic_color_query_answers_background_when_enabled() {
        let _guard = lock_scheme();
        byteui::theme::color::set_scheme(byteui::theme::color::ColorScheme::Dark); // 与「默认即 Dark」的假设对齐,显式写一遍避免依赖执行顺序
        let mut t = TerminalModel::new(40, 10);
        t.set_answer_dynamic_color(true);
        let responses = t.feed(b"\x1b]11;?\x07");
        assert_eq!(responses, b"\x1b]11;rgb:0a0a/0e0e/1616\x07");
    }

    #[test]
    fn dynamic_color_query_answers_foreground_when_enabled() {
        let _guard = lock_scheme();
        byteui::theme::color::set_scheme(byteui::theme::color::ColorScheme::Dark);
        let mut t = TerminalModel::new(40, 10);
        t.set_answer_dynamic_color(true);
        let responses = t.feed(b"\x1b]10;?\x07");
        assert_eq!(responses, b"\x1b]10;rgb:9a9a/b4b4/c4c4\x07");
    }

    #[test]
    fn dynamic_color_query_reflects_light_scheme_when_enabled() {
        let _guard = lock_scheme();
        byteui::theme::color::set_scheme(byteui::theme::color::ColorScheme::Light);
        let mut t = TerminalModel::new(40, 10);
        t.set_answer_dynamic_color(true);
        let responses = t.feed(b"\x1b]11;?\x07");
        byteui::theme::color::set_scheme(byteui::theme::color::ColorScheme::Dark);
        assert_eq!(responses, b"\x1b]11;rgb:fefe/f2f2/e4e4\x07");
    }

    // ---- 抽库黄金测试(S6b) ----
    //
    // 黄金文件在抽库**之前**于现状上生成一次(`UPDATE_GOLDEN=1 cargo test
    // -p dozer-app golden_corpus`),之后搬迁过程中**不得重新生成**:抽库
    // 前后这条测试必须原样通过。它把一大份终端语料的模型快照(每个单元格
    // 的字符/前景/背景/flags、光标、各模式标志、网格尺寸、回滚行数)固定
    // 下来,保证 `dozer-panel-term` 的搬迁不改变任何渲染相关数值。
    const TERM_GOLDEN: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../dozer-app/tests/fixtures/term_golden.txt"
    );

    const SGR_STEPS: [&str; 8] = [
        "\x1b[30mA\x1b[31mB\x1b[32mC\x1b[33mD",
        "\x1b[34mE\x1b[35mF\x1b[36mG\x1b[37mH",
        "\x1b[90mI\x1b[91mJ\x1b[92mK\x1b[93mL",
        "\x1b[94mM\x1b[95mN\x1b[96mO\x1b[97mP",
        "\x1b[40mQ\x1b[41mR\x1b[42mS\x1b[43mT",
        "\x1b[44mU\x1b[45mV\x1b[46mW\x1b[47mX",
        "\x1b[100mY\x1b[101mZ\x1b[102ma\x1b[103mb",
        "\x1b[104mc\x1b[105md\x1b[106me\x1b[107mf",
    ];

    type GoldenChunks = Vec<Vec<u8>>;
    /// `(名字, cols, rows, 喂入字节块, 可选 scroll_display 增量)`。
    type GoldenScenario = (&'static str, u16, u16, GoldenChunks, Option<i32>);

    /// 覆盖面(Review Focus 1、2):SGR 前景/背景/反相/粗体/下划线、256 色与
    /// 真彩色、光标移动、清屏、备用屏、滚动区域、制表符、反相空格假光标、
    /// CJK、emoji、组合附加符、行尾折行处的双宽字符。每段 `(名字, cols,
    /// rows, 喂入字节块, 可选 scroll_display 增量)`。
    fn golden_corpus() -> Vec<GoldenScenario> {
        let mut out: Vec<GoldenScenario> = vec![
            ("empty", 10, 3, vec![], None),
            ("plain_text", 40, 6, vec![b"hello dozer".to_vec()], None),
            ("line_wrap", 10, 4, vec![b"0123456789ABCDEF".to_vec()], None),
            (
                "newline_cr",
                10,
                5,
                vec![b"one\r\ntwo\r\nthree".to_vec()],
                None,
            ),
            ("cr_overwrite", 20, 4, vec![b"hello\rbye".to_vec()], None),
            ("backspace", 20, 4, vec![b"abc\x08\x08X".to_vec()], None),
            ("tabs", 30, 4, vec![b"a\tb\tc\td".to_vec()], None),
            (
                "custom_tab_stops",
                30,
                4,
                vec![b"a\tb\x1b[3g\x1b[5Gc\td".to_vec()],
                None,
            ),
            (
                "clear_screen",
                20,
                5,
                vec![b"abc\x1b[2J\x1b[Hxyz".to_vec()],
                None,
            ),
            (
                "erase_line",
                20,
                4,
                vec![b"abcdef\r\x1b[Kxy".to_vec()],
                None,
            ),
            (
                "erase_char",
                20,
                4,
                vec![b"abcdef\r\x1b[2C\x1b[2P".to_vec()],
                None,
            ),
            (
                "insert_delete_chars",
                20,
                4,
                vec![b"abcdevw\r\x1b[2C\x1b[2@\x1b[3D\x1b[P".to_vec()],
                None,
            ),
            (
                "insert_delete_lines",
                20,
                5,
                vec![b"a\r\nb\r\nc\r\n\x1b[2;1H\x1b[L\x1b[3;1H\x1b[M".to_vec()],
                None,
            ),
            (
                "cursor_moves",
                40,
                6,
                vec![b"\x1b[3;5H*\x1b[1;1H@\x1b[6;40H#".to_vec()],
                None,
            ),
            (
                "cursor_relative_and_clamp",
                10,
                4,
                vec![b"\x1b[3A\x1b[2C*\x1b[999;999H!".to_vec()],
                None,
            ),
            (
                "save_restore_cursor",
                20,
                4,
                vec![b"\x1b[sab\x1b[2;3Hcd\x1b[uXY".to_vec()],
                None,
            ),
            (
                "scroll_region",
                20,
                6,
                vec![b"\x1b[2;5r\x1b[5;1Hone\r\ntwo\r\nthree\r\nfour".to_vec()],
                None,
            ),
            (
                "scroll_up_down",
                20,
                5,
                vec![b"a\r\nb\r\nc\r\nd\r\n\x1b[2S\x1b[T".to_vec()],
                None,
            ),
            (
                "alt_screen",
                40,
                6,
                vec![b"main\x1b[?1049hALT\x1b[?1049l!".to_vec()],
                None,
            ),
            (
                "reverse_video_mode",
                20,
                4,
                vec![b"\x1b[?5habc\x1b[?5l".to_vec()],
                None,
            ),
            (
                "inverse_fake_cursor",
                30,
                4,
                vec![b"\x1b[?25l> hi\x1b[7m \x1b[27m".to_vec()],
                None,
            ),
            (
                "sgr_16_colors",
                40,
                6,
                SGR_STEPS.iter().map(|s| s.as_bytes().to_vec()).collect(),
                None,
            ),
            (
                "sgr_bold_underline_strike",
                30,
                4,
                vec![b"\x1b[1mbold\x1b[0m \x1b[4munder\x1b[0m \x1b[9mstrike\x1b[0m".to_vec()],
                None,
            ),
            (
                "truecolor",
                30,
                4,
                vec![b"\x1b[38;2;12;34;56mX\x1b[48;2;210;30;90mY\x1b[0mZ".to_vec()],
                None,
            ),
            (
                "indexed_256",
                30,
                4,
                vec![b"\x1b[38;5;196mR\x1b[38;5;46mG\x1b[48;5;21mB\x1b[0m".to_vec()],
                None,
            ),
            ("cjk", 40, 6, vec!["你好世界".as_bytes().to_vec()], None),
            (
                "cjk_wraps_at_edge",
                6,
                4,
                vec!["你好世界你好".as_bytes().to_vec()],
                None,
            ),
            (
                "wide_at_wrap_edge",
                5,
                4,
                vec!["ab你".as_bytes().to_vec()],
                None,
            ),
            (
                "cjk_mixed_ascii",
                12,
                4,
                vec!["x你y好z".as_bytes().to_vec()],
                None,
            ),
            ("emoji", 40, 6, vec!["😀🎉🚀".as_bytes().to_vec()], None),
            ("emoji_zwj", 40, 6, vec!["👨‍👩‍👧".as_bytes().to_vec()], None),
            (
                "combining_marks",
                40,
                6,
                vec!["e\u{0301}a\u{0308}n\u{0303}".as_bytes().to_vec()],
                None,
            ),
            (
                "control_chars",
                20,
                4,
                vec![b"a\x07b\tc\x08d".to_vec()],
                None,
            ),
            (
                "osc_title_and_hyperlink",
                30,
                4,
                vec![b"\x1b]0;title\x07\x1b]8;;https://example.com\x07link\x1b]8;;\x07".to_vec()],
                None,
            ),
            (
                "history_bottom",
                20,
                4,
                vec![b"0\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\r\n".to_vec()],
                None,
            ),
            (
                "history_scrolled_back",
                20,
                4,
                vec![b"0\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\r\n".to_vec()],
                Some(3),
            ),
            (
                "history_scrolled_to_top",
                20,
                4,
                vec![b"0\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\r\n".to_vec()],
                Some(1000),
            ),
            (
                "cursor_visible_off",
                20,
                4,
                vec![b"\x1b[?25lhi".to_vec()],
                None,
            ),
            ("app_cursor_mode", 20, 4, vec![b"\x1b[?1hhi".to_vec()], None),
            (
                "bracketed_paste",
                20,
                4,
                vec![b"\x1b[?2004hhi".to_vec()],
                None,
            ),
            (
                "mouse_reporting_sgr",
                20,
                4,
                vec![b"\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006hhi".to_vec()],
                None,
            ),
            (
                "incremental_chunks",
                24,
                5,
                vec![
                    b"\x1b[31mred".to_vec(),
                    " 你好".as_bytes().to_vec(),
                    b"\x1b[0m\r\nnext".to_vec(),
                ],
                None,
            ),
            (
                "all_modes_on",
                30,
                5,
                vec![b"\x1b[?1h\x1b[?2004h\x1b[?1000h\x1b[?1006h\x1b[?25l\x1b[1;31;44mOK".to_vec()],
                None,
            ),
        ];
        // 语料里必须同时覆盖到真彩色/256 色/反相/宽字符,避免日后删改时
        // 悄悄失去一类覆盖。
        out.push((
            "mixed_render_focus",
            40,
            6,
            vec![
                b"\x1b[1;38;2;255;0;128mBOLD-TRUECOLOR\x1b[0m\r\n".to_vec(),
                b"\x1b[48;5;202m 256-bg \x1b[0m\r\n".to_vec(),
                b"\x1b[7m fake c \x1b[27m".to_vec(),
                "😀你好e\u{0301}".as_bytes().to_vec(),
            ],
            None,
        ));
        out
    }

    fn golden_char_token(ch: char) -> String {
        match ch {
            ' ' => "\\u{20}".to_string(),
            '!'..='~' if !matches!(ch, '/' | '|' | ',' | '\\') => ch.to_string(),
            _ => format!("\\u{{{:X}}}", ch as u32),
        }
    }

    fn golden_cell_token(cell: &Cell) -> String {
        let mut flags = String::new();
        if cell.bold {
            flags.push('b');
        }
        if cell.wide {
            flags.push('w');
        }
        if cell.spacer {
            flags.push('s');
        }
        if cell.selected {
            flags.push('l');
        }
        if cell.inverse {
            flags.push('i');
        }
        if flags.is_empty() {
            flags.push('-');
        }
        let fg = format!("{:02x}{:02x}{:02x}", cell.fg.0, cell.fg.1, cell.fg.2);
        let bg = cell
            .bg
            .map(|(r, g, b)| format!("{r:02x}{g:02x}{b:02x}"))
            .unwrap_or_else(|| "-".to_string());
        format!("{fg}/{bg}/{flags}/{}", golden_char_token(cell.ch))
    }

    fn render_golden() -> String {
        use std::fmt::Write as _;

        let mut text = String::new();
        for (idx, (name, cols, rows, chunks, scroll)) in golden_corpus().into_iter().enumerate() {
            for scheme in [
                byteui::theme::color::ColorScheme::Dark,
                byteui::theme::color::ColorScheme::Light,
            ] {
                byteui::theme::color::set_scheme(scheme);
                let mut model = TerminalModel::new(cols, rows);
                for chunk in &chunks {
                    let _ = model.feed(chunk);
                }
                if let Some(delta) = scroll {
                    model.scroll_display(delta);
                }
                let lines = model.visible_lines();
                let (dcols, drows) = model.grid_dims();
                let (cursor_col, cursor_row) = model.cursor();
                let _ = writeln!(
                    text,
                    "## {:02} {name} scheme={scheme:?} cols={cols} rows={rows} dims={dcols}x{drows} \
                     history={} offset={} cursor=({cursor_col},{cursor_row}) \
                     cursor_visible={} app_cursor={} bracketed={} mouse={} sgr={}",
                    idx + 1,
                    model.history_len(),
                    model.display_offset(),
                    model.cursor_visible(),
                    model.app_cursor_mode(),
                    model.bracketed_paste(),
                    model.mouse_report_mode(),
                    model.sgr_mouse(),
                );
                for (row, cells) in lines.iter().enumerate() {
                    let _ = write!(text, "R{row:02}");
                    for cell in cells {
                        text.push('|');
                        text.push_str(&golden_cell_token(cell));
                    }
                    text.push('\n');
                }
            }
        }
        text
    }

    #[test]
    fn golden_corpus_visible_lines_cursor_and_modes() {
        let _guard = lock_scheme();
        let actual = render_golden();
        byteui::theme::color::set_scheme(byteui::theme::color::ColorScheme::Dark);
        if std::env::var_os("UPDATE_GOLDEN").is_some() {
            std::fs::write(TERM_GOLDEN, &actual).expect("写终端黄金文件");
            return;
        }
        let expected = std::fs::read_to_string(TERM_GOLDEN)
            .expect("缺少终端黄金文件:先在抽库之前用 UPDATE_GOLDEN=1 生成并提交");
        assert!(
            actual == expected,
            "终端渲染快照与黄金不一致(抽库不得改变它)。首个差异行:\n{}",
            actual
                .lines()
                .zip(expected.lines())
                .enumerate()
                .find(|(_, (a, b))| a != b)
                .map(|(i, (a, b))| format!("line {}: actual={a:?} expected={b:?}", i + 1))
                .unwrap_or_else(|| format!(
                    "length differs: actual {} lines, expected {} lines",
                    actual.lines().count(),
                    expected.lines().count()
                ))
        );
    }

    // ---- 退化尺寸与脏输入钉死测试(S6b Task 2) ----
    //
    // 这些测试把**现状行为**固定下来。若发现既有缺陷,按现状保留并写进
    // S6b 报告交用户裁决,不在抽库时顺手改模型。

    #[test]
    fn one_by_one_grid_does_not_panic() {
        let mut t = TerminalModel::new(1, 1);
        let _ = t.feed(b"hello\r\nworld\x1b[31m!");
        let _ = t.visible_lines();
        let _ = t.cursor();
        assert_eq!(t.grid_dims(), (1, 1));
        let _ = t.history_len();
        let _ = t.selection_text();
        t.selection_start(0, 0, false);
        t.selection_update(5, 5, true);
        let _ = t.selection_text();
        t.selection_clear();
        t.resize(1, 1);
        let _ = t.feed(b"y");
        let _ = t.visible_lines();
        let _ = t.cursor();
    }

    /// **既有缺陷(按现状保持,见 S6b 报告)**:`alacritty_terminal` 的网格
    /// 不支持 0 行/0 列。
    /// - `rows == 0`:`new(0,0)` / `new(1,0)` 的快照能读,但 `feed` 在
    ///   `grid/storage.rs` 的 `compute_index` 断言处 panic;
    /// - `cols == 0`:`new(0,1)` 与 `resize(0,*)` 之后连 `visible_lines()`
    ///   都会 panic(末列索引下溢)。
    ///
    /// 本测试原样钉住"零尺寸不应 panic"的期望,现状不满足,故 `#[ignore]`;
    /// 将来修好模型后去掉 ignore 即可作为回归测试。
    #[test]
    #[ignore = "既有缺陷,按现状保持,见 S6b 报告"]
    fn new_and_resize_to_zero_or_one_cell_do_not_panic() {
        for (cols, rows) in [(0, 0), (0, 1), (1, 0)] {
            let mut t = TerminalModel::new(cols, rows);
            let _ = t.feed(b"hello\r\nworld\x1b[31m!");
            let _ = t.visible_lines();
            let _ = t.cursor();
            let _ = t.grid_dims();
            let _ = t.history_len();
            let _ = t.selection_text();
            t.selection_start(0, 0, false);
            t.selection_update(5, 5, true);
            let _ = t.selection_text();
            t.selection_clear();
            t.resize(0, 0);
            let _ = t.feed(b"x");
            let _ = t.visible_lines();
        }
    }

    #[test]
    fn feeding_truncated_and_invalid_sequences_does_not_panic() {
        let mut t = TerminalModel::new(20, 5);
        // 截断的 CSI、无结束符的 OSC、孤立的 UTF-8 续字节、非法起始字节、
        // 以及跨 feed 边界被劈开的 CSI。
        for chunk in [
            &b"\x1b["[..],
            &b"\x1b]0;"[..],
            &b"\x80\xbf"[..],
            &b"\xff\xfe"[..],
            &b"\x1b[38;2;"[..],
            &b"\x1b["[..],
            &b"3"[..],
            &b"1mtext"[..],
        ] {
            let _ = t.feed(chunk);
        }
        // 超长 CSI 参数:不 panic、后续输出仍能落格。
        let long_csi = format!("\x1b[{}m", "9".repeat(100_000));
        let _ = t.feed(long_csi.as_bytes());
        let _ = t.feed(b"done");
        assert!(
            t.visible_lines().iter().flatten().any(|c| c.ch == 'd'),
            "脏输入之后合法文本仍应写入网格"
        );
        // 孤立的 0xFF/0xFE 与截断序列之后,光标与快照仍可安全读取。
        let _ = t.cursor();
        let _ = t.grid_dims();
        let _ = t.history_len();
    }

    #[test]
    fn very_long_single_line_does_not_grow_unbounded() {
        // 10 万字节无换行:按 80 列折行,历史行数应远低于 scrollback 上限,
        // 视口行数恒等于网格行数。
        let mut t = TerminalModel::new(80, 24);
        let _ = t.feed(&vec![b'x'; 100_000]);
        assert_eq!(t.grid_dims(), (80, 24));
        assert_eq!(t.visible_lines().len(), 24);
        assert!(
            t.history_len() <= 10_000,
            "history_len={} 超出默认 scrollback 上限",
            t.history_len()
        );
    }

    #[test]
    fn scrollback_is_bounded() {
        // alacritty_terminal `Config::default().scrolling_history` 的现状值
        // 是 10000(见 `TerminalModel::new` 用的 `Config::default()`)。
        let mut t = TerminalModel::new(10, 4);
        for _ in 0..200_000 {
            let _ = t.feed(b"x\r\n");
        }
        assert!(
            t.history_len() <= 10_000,
            "history_len={} 超出配置上限 10000",
            t.history_len()
        );
    }

    #[test]
    fn selection_dragged_outside_the_grid_is_clamped() {
        let mut t = TerminalModel::new(10, 3);
        let _ = t.feed(b"abc\r\ndef");
        t.selection_start(0, 0, false);
        t.selection_update(1000, 1000, true);
        let text = t.selection_text().expect("拖出网格仍应得到选区文本");
        let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
        assert_eq!(lines.first().copied(), Some("abc"));
        assert_eq!(lines.last().copied(), Some("def"));
        for line in &lines {
            assert!(line.chars().count() <= 10, "选区越出网格: {line:?}");
        }

        // 起点也在网格外:钳到边缘,不 panic。
        t.selection_start(1000, 1000, false);
        t.selection_update(0, 0, false);
        let _ = t.selection_text();
    }

    #[test]
    fn resize_smaller_after_selecting_keeps_selection_in_bounds() {
        let mut t = TerminalModel::new(20, 6);
        let _ = t.feed(b"abcdef\r\nghijkl");
        t.selection_start(0, 0, false);
        t.selection_update(5, 1, true);
        assert!(t.selection_text().is_some());

        t.resize(5, 2);
        if let Some(text) = t.selection_text() {
            for line in text.lines() {
                assert!(line.chars().count() <= 5, "缩小网格后选区越界: {line:?}");
            }
        }
        // 缩到 1x1 也不能 panic。
        t.resize(1, 1);
        let _ = t.selection_text();
        let _ = t.visible_lines();
    }
}
