# 数据库面板好用化 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 修掉数据库面板的键盘串扰、不加载、对不齐等问题,并补上网格、复制导出、SQL 高亮历史和数据源卡片。

**Architecture:** 全部在 iced 原生控件内完成。可测的逻辑(列宽、可见行、排序、导出、历史、分词)写成纯函数,各放一个新文件;视图只做拼装。剪贴板与系统保存框沿用"面板发消息、`platform/window_events.rs` 拦截"的既有做法。

**Tech Stack:** Rust、iced 0.14、sqlx 0.8、mongodb、rfd。

**Spec:** `docs/superpowers/specs/2026-12-29-database-panel-usability-design.md`

下文路径省略前缀 `crates/dozer-app/src/`;`db/` 指 `extensions/database/`。

## Global Constraints

- 只用 iced 0.14 生态;不引入 webview 宿主、`syntect`、`iced_highlighter`;不新增 crates.io 依赖。
- SQL 编辑器、网格单元格、详情条用 `assets::fonts::code_font()`,其余系统默认字体;含中文的文本用 `Shaping::Advanced`。
- 执行按钮用 `dozer_ui::action_button`;图标按钮用 `icon_button_entry`;颜色只用现有主题令牌。
- 一次性失败走 `ws_state.outbox`(Toast);查询错误内联显示。
- 日志走 `dozer_core::log_*!`,**不得**记录 SQL、结果值或密码。
- 文案同时进 `locales/panels/database/en.json` 与 `zh-CN.json`,代码里的 fallback 与英文一致。
- 不改 `.dozer/database.json` 的形状。
- 每个提交说明用 `fix(database):` 或 `feat(database):` 前缀。
- 每个任务结束跑 `cargo test -p dozer-app database` 与 `cargo clippy -p dozer-app --all-targets`,全过才提交。

## Review Focus

1. 结果有重名列(`SELECT a.id, b.id`):JSON 导出/复制整行不能丢列,后者键名加 `_2`(Task 7)。
2. 单元格是几 MB 的长文本:列宽计算与截断只扫前若干字符,不卡界面(Task 5)。
3. 滚到底后换页或重查得到更少的行:可见区间要夹住,不空白、不越界(Task 5)。
4. 0 行、0 列结果:网格与四种导出都不 panic(Task 5、7)。
5. 历史文件损坏:按空历史处理,下次写入覆盖,面板可用(Task 9)。

---

### Task 1: 键盘不再串进终端

**Files:**
- Modify: `db/view.rs`(`DB_FORM_FIELD_COMPONENTS`、`CaptureFormFocus`、`new_tab_field_id`)

**Interfaces:**
- Produces: `pub(crate) const DB_INPUT_IDS: &[&str]`,含 `db-form-*` 八个以及 `db-query`、`db-browse-where`、`db-browse-order`、`db-tree-filter`、`db-cell-detail`;`pub(crate) fn is_database_input_id(id: &widget::Id) -> bool`。

- [ ] **Step 1: 先复现** — 跑 GUI,终端与数据库面板同屏,在 WHERE 框打字,确认终端收到输入。复现不出就停下来告诉用户,不要继续按猜测改。
- [ ] **Step 2: 写失败测试**

```rust
#[test]
fn every_database_input_blocks_terminal_forwarding() {
    for id in ["db-query", "db-browse-where", "db-browse-order",
               "db-tree-filter", "db-cell-detail", "db-form-password"] {
        assert!(is_database_input_id(&iced_widget::core::widget::Id::new(id)), "{id}");
    }
    assert!(!is_database_input_id(&iced_widget::core::widget::Id::new("db-unknown")));
}
```

- [ ] **Step 3: 实现** — `CaptureFormFocus::focusable` 改用 `is_database_input_id`。放行链路(`database_form_open`)不改名不改结构。
- [ ] **Step 4: 测试通过;按 Step 1 的步骤复验**:三个框里打字和回车,终端都无反应;点回终端后能正常输入。
- [ ] **Step 5: Commit** — `fix(database): keep typing in database inputs out of the terminal`

### Task 2: 开页签即查询,改页大小即重查

**Files:**
- Modify: `db/update.rs`(`OpenTableTab`、`OpenCollectionTab`、`BrowsePageSizeChanged`);测试在 `db/mod.rs` 的 `content_message_tests`

**Interfaces:**
- Consumes: `dispatch_browse_run(ws_state, app_state, tab_id, project_id, repo_path, handle, emit)`;`DatabaseContentState::open_table/open_collection -> usize`。
- Produces: 只有**新开**的页签才查;判断用打开前后的 `tabs().len()`。

- [ ] **Step 1: 写失败测试**(先给 `ws.sources` 塞一个 id 为 `s1` 的 SQLite 源)

```rust
// opening_a_table_starts_loading:
assert!(browse(&ws, tab_id).loading);
// refocusing_an_open_tab_does_not_requery: 先把 loading 置 false,再发同一个 OpenTableTab
assert!(!browse(&ws, tab_id).loading);
// changing_page_size_requeries_from_first_page: page=3, loading=false 后发 BrowsePageSizeChanged(tab_id, 100)
assert_eq!((b.page, b.page_size, b.loading), (0, 100, true));
```

- [ ] **Step 2: 跑测试确认失败**(`cargo test -p dozer-app content_message_tests`,断言 `loading` 为 false)
- [ ] **Step 3: 实现**
- [ ] **Step 4: 测试通过**
- [ ] **Step 5: Commit** — `fix(database): load rows as soon as a table tab opens`

### Task 3: 结果上限、耗时、标识符转义

**Files:**
- Modify: `db/view.rs`(`QueryResult`、`QueryState`、`quote_table`)、`db/update.rs`(`run_query`、`apply_query_result`、`QueryRun`)

**Interfaces:**
- Produces: `pub(crate) const QUERY_ROW_LIMIT: usize = 1000`;`QueryResult.truncated: bool`;`QueryState.started: Option<Instant>`、`QueryState.elapsed: Option<Duration>`;`pub(crate) fn quote_ident(kind: DriverKind, name: &str) -> String`(Postgres 用 `"`,MySQL/SQLite 用反引号,内部同种引号翻倍),`quote_table` 改为调用它。

- [ ] **Step 1: 写失败测试**(SQLite 临时库)

```rust
// run_query_stops_at_row_limit: 用递归 CTE 造 1500 行
let QueryOutcome::Rows(r) = run_query(DriverKind::Sqlite, &url,
    "WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM t WHERE n<1500) SELECT n FROM t").await.unwrap() else { panic!() };
assert_eq!((r.rows.len(), r.truncated), (1000, true));
// quote_ident_escapes_embedded_quotes:
assert_eq!(quote_ident(DriverKind::Postgres, "a\"b"), "\"a\"\"b\"");
assert_eq!(quote_ident(DriverKind::MySQL, "a`b"), "`a``b`");
```

- [ ] **Step 2: 确认失败**
- [ ] **Step 3: 实现** — `Rows` 分支改用 `fetch` 流,`take(QUERY_ROW_LIMIT + 1)` 后截断;结果区在 `truncated` 时显示 `query.truncated`(`Only the first {n} rows are shown` / `仅显示前 {n} 行`),并显示耗时 `query.elapsed`(`{ms} ms`)。
- [ ] **Step 4: 通过**
- [ ] **Step 5: Commit** — `fix(database): cap console results and escape identifiers`

### Task 4: 列头排序

**Files:**
- Create: `db/grid.rs`(本任务只放排序函数);Modify: `db/mod.rs`(挂模块)、`db/state.rs`、`db/update.rs`、`db/view.rs`

**Interfaces:**
- Consumes: `quote_ident`。
- Produces: `pub(crate) enum SortDir { Asc, Desc }`;`pub(crate) fn sort_of(kind: DriverKind, order_by: &str, column: &str) -> Option<SortDir>`;`pub(crate) fn next_order_by(kind: DriverKind, order_by: &str, column: &str) -> String`;`Message::BrowseSort(usize /*tab_id*/, String /*column*/)`。

- [ ] **Step 1: 写失败测试**

```rust
let k = DriverKind::Postgres;
assert_eq!(next_order_by(k, "", "title"), "\"title\" ASC");
assert_eq!(next_order_by(k, "\"title\" ASC", "title"), "\"title\" DESC");
assert_eq!(next_order_by(k, "\"title\" DESC", "title"), "");
assert_eq!(next_order_by(k, "id ASC, name", "title"), "\"title\" ASC");
assert_eq!(sort_of(k, "\"title\" DESC", "title"), Some(SortDir::Desc));
```

另加状态测试 `sorting_requeries_from_first_page`:发 `BrowseSort` 后 `page == 0 && loading`。

- [ ] **Step 2: 确认失败**
- [ ] **Step 3: 实现** — 当前排序列标题后加 `↑`/`↓`;Mongo 与查询结果的列头不可点。
- [ ] **Step 4: 通过**
- [ ] **Step 5: Commit** — `fix(database): sort by column header and requery`

### Task 5: 对齐、虚拟化的结果网格

**Files:**
- Modify: `db/grid.rs`、`db/view.rs`(删 `result_table`,工具行改样式)、`db/update.rs`、`db/state.rs`

**Interfaces:**
- Produces:
  - `pub(crate) const ROW_HEIGHT: f32 = 24.0; COL_MIN: f32 = 64.0; COL_MAX: f32 = 360.0;`
  - `pub(crate) fn display_width(s: &str) -> usize`(码点 ≥ 0x2E80 记 2,只扫前 200 字符)
  - `pub(crate) fn column_widths(result: &QueryResult, char_px: f32) -> Vec<f32>`(含表头,加左右内边距后夹取)
  - `pub(crate) fn fit_cell(s: &str, width: f32, char_px: f32) -> String`(只取首行,超宽或有后续行时以 `…` 结尾)
  - `pub(crate) fn visible_range(offset_y: f32, viewport_h: f32, total: usize, overscan: usize) -> std::ops::Range<usize>`
  - `pub(crate) struct GridState { pub widths: Vec<f32>, pub offset_y: f32, pub viewport_h: f32, pub selected: Option<(usize, usize)> }`,挂在 `BrowseState.grid` 与 `QueryState.grid`
  - `pub(crate) fn view_grid<'a>(tab_id: usize, result: &'a QueryResult, grid: &'a GridState, sort: Option<(DriverKind, &'a str)>) -> Element<'a, Message, …>`
  - `Message::GridScrolled(usize, f32 /*offset_y*/, f32 /*viewport_h*/)`、`Message::CellSelected(usize, usize, usize)`

- [ ] **Step 1: 写失败测试**

```rust
assert_eq!(display_width("ab中"), 4);
assert_eq!(display_width(&"x".repeat(5_000_000)), 200);
assert_eq!(column_widths(&QueryResult::default(), 7.0), Vec::<f32>::new());
let w = column_widths(&result(&["id"], &[&["1"]]), 7.0);
assert_eq!(w, vec![COL_MIN]);
assert!(fit_cell("line1\nline2", 300.0, 7.0).ends_with('…'));
assert_eq!(visible_range(0.0, 240.0, 500, 5), 0..15);
assert_eq!(visible_range(99_999.0, 240.0, 3, 5), 0..3);
assert_eq!(visible_range(0.0, 0.0, 500, 5), 0..100); // 视口高度未知
```

- [ ] **Step 2: 确认失败**
- [ ] **Step 3: 实现纯函数**
- [ ] **Step 4: 实现 `view_grid`**
  - 一个 `Direction::Both` 的 `scrollable`,`on_scroll` 发 `GridScrolled`;内容是表头占位 + 上空白 + 可见行 + 下空白。
  - 表头用 `stack!` 叠在内容上,纵向偏移 = `offset_y`,这样横向随内容走、纵向固定。快速滚动错位明显时退为不固定,并在交付时说明。
  - 首列行号;单元格定宽、`Wrapping::None`;斑马纹;选中格金色描边;`NULL` 用 `dim`。
  - 用 `keyed_column` 按 `(tab_id, run_seq)` 包住网格;新结果落地与 `SelectTab` 时把 `offset_y` 清零、`selected` 清空,二者保持一致。
  - `widths` 在 `apply_browse_result`/`apply_query_result` 里算一次。
  - 工具行:上一页/下一页改成带描边的小按钮并显示页号 `browse.page`(`Page {n}` / `第 {n} 页`)。
- [ ] **Step 5: 通过;人工看**:宽表横向滚动对齐,500 行滚动流畅,中文列不重叠
- [ ] **Step 6: Commit** — `feat(database): aligned, virtualized result grid`

### Task 6: 单元格详情与复制

**Files:**
- Modify: `db/grid.rs`、`db/view.rs`、`db/state.rs`、`db/update.rs`、`app/update/database_ui.rs`、`platform/window_events.rs`(照 `files::Message::CopyPath` 的拦截写法)

**Interfaces:**
- Consumes: `GridState.selected`、`Message::CellSelected`。
- Produces: `GridState.detail: iced_widget::text_editor::Content`;`Message::CellDetailAction(usize, text_editor::Action)`、`Message::CellDetailClose(usize)`、`Message::CellContextMenu(usize, usize, usize)`、`Message::CopyText(String)`;`pub(crate) fn detail_text(cell: &CellValue) -> String`(能解析成 JSON 对象/数组则缩进,否则原文;`Null` → `NULL`)。

- [ ] **Step 1: 写失败测试**

```rust
assert_eq!(detail_text(&CellValue::Text("{\"a\":1}".into())), "{\n  \"a\": 1\n}");
assert_eq!(detail_text(&CellValue::Text("42".into())), "42");
assert_eq!(detail_text(&CellValue::Null), "NULL");
// detail_is_read_only: 发 CellDetailAction(Edit::Insert('x')) 后 detail.text() 不变
```

- [ ] **Step 2: 确认失败**
- [ ] **Step 3: 实现** — 详情条在网格下方(高 140,标题 `列名 (第 N 行)` + 复制 + 关闭);`text_editor` 的 id 为 `db-cell-detail`,忽略 `Action::is_edit()`。右键:macOS 用 `self.menu_show` 弹"复制单元格 / 复制列名";其它平台右键只选中单元格。`CopyText` 在 `window_events.rs` 写剪贴板。"复制整行"在 Task 7 加。
- [ ] **Step 4: 通过**
- [ ] **Step 5: Commit** — `feat(database): cell detail and copy`

### Task 7: 复制与导出整页

**Files:**
- Create: `db/export.rs`;Modify: `db/mod.rs`、`db/view.rs`、`db/state.rs`、`db/update.rs`、`app/update/database_ui.rs`、`platform/window_events.rs`

**Interfaces:**
- Produces: `pub(crate) enum ExportFormat { Csv, Json, Markdown, Insert }`;`pub(crate) fn to_csv(&QueryResult) -> String`、`to_json(&QueryResult) -> String`、`to_markdown(&QueryResult) -> String`、`to_insert(kind: DriverKind, schema: Option<&str>, table: &str, result: &QueryResult) -> String`;`Message::CopyResult(usize, ExportFormat)`、`Message::ExportResult(usize, ExportFormat)`;`Message::ExportFailed(dozer_model::LocalizedText)`。
- Consumes: `quote_ident`、`quote_table`、`Message::CopyText`。

- [ ] **Step 1: 写失败测试**(`r` = 列 `id,note,id`,行 `["1", "a,\"b\"\nc|d", NULL]`)

```rust
assert_eq!(to_csv(&r), "id,note,id\r\n1,\"a,\"\"b\"\"\nc|d\",\r\n");
let v: serde_json::Value = serde_json::from_str(&to_json(&r)).unwrap();
assert_eq!(v[0]["id"], "1");
assert!(v[0]["id_2"].is_null());
assert!(to_markdown(&r).contains("a,\"b\"<br>c\\|d"));
assert_eq!(to_insert(DriverKind::Sqlite, None, "t", &single("name", "O'Hara")),
           "INSERT INTO `t` (`name`) VALUES ('O''Hara');\n");
// NULL 在 INSERT 里是裸 NULL;MySQL 的字符串里反斜杠要翻倍
// 空结果:四个函数都返回而不 panic,to_json 为 "[]"
```

- [ ] **Step 2: 确认失败**
- [ ] **Step 3: 实现格式化函数**
- [ ] **Step 4: 接界面** — 单元格右键菜单加"复制整行(JSON)"(单行结果过 `to_json`)。工具行两个下拉"复制 ▾"/"导出 ▾"(`byteui::form::select`),INSERT 只在关系型表页签出现;旁边标 `export.scope`(`{n} rows on this page` / `本页 {n} 行`)。`ExportResult` 在 `window_events.rs` 用 `rfd::FileDialog` 存盘,默认文件名 `<表名或 query>.<csv|json|md|sql>`;写失败发 `ExportFailed`,进 `outbox`。
- [ ] **Step 5: 通过**
- [ ] **Step 6: Commit** — `feat(database): copy and export results`

### Task 8: SQL 编辑器:快捷键、选中执行、高亮

**Files:**
- Create: `db/highlight.rs`;Modify: `db/mod.rs`、`db/view.rs`(`query_view`)、`db/update.rs`(`QueryRun`)

**Interfaces:**
- Produces: `pub(crate) enum TokenKind { Keyword, String, Number, Comment, Plain }`;`pub(crate) fn tokenize(line: &str, in_block_comment: bool) -> (Vec<(std::ops::Range<usize>, TokenKind)>, bool)`;`pub(crate) struct SqlHighlighter`(实现 `iced_widget::core::text::Highlighter`,每行缓存块注释状态);`pub(crate) fn sql_to_run(content: &text_editor::Content) -> String`(选区非空白则用选区,否则全文)。

- [ ] **Step 1: 写失败测试**

```rust
let (t, open) = tokenize("select 'a--b', 12 -- c", false);
// 依次:Keyword(select)、String('a--b')、Number(12)、Comment(-- c)
assert!(!open);
assert!(tokenize("/* x", false).1);
assert!(!tokenize("y */ from t", true).1);
// sql_to_run 无选区时返回全文;全选后返回全文;选中一行时只返回该行
```

- [ ] **Step 2: 确认失败**
- [ ] **Step 3: 实现** — 编辑器改为直接用 `iced_widget::text_editor`(样式抄 `byteui::form::text_area`):id `db-query`、`code_font()`、高 200、`highlight_with::<SqlHighlighter>`、`key_binding`:`⌘+Enter`(非 mac 为 Ctrl)→ `Binding::Custom(Message::QueryRun(tab_id))`,其余走默认。关键字表用常见 SQL 保留字,不分大小写。执行按钮换成 `dozer_ui::action_button`,`busy = q.running`。`QueryRun` 用 `sql_to_run`,空白语句直接返回,运行中忽略。
- [ ] **Step 4: 通过;人工验证** Cmd+Enter 执行且不插入换行,选中部分执行,中文输入法组字正常
- [ ] **Step 5: Commit** — `feat(database): run shortcut, selection run and SQL highlighting`

### Task 9: 查询历史

**Files:**
- Create: `db/history.rs`;Modify: `db/mod.rs`、`db/state.rs`、`db/update.rs`、`db/view.rs`

**Interfaces:**
- Produces: `pub(crate) const HISTORY_LIMIT: usize = 200`;`pub(crate) struct HistoryEntry { pub at_ms: i64, pub source_name: String, pub ok: bool, pub sql: String }`(serde);`pub(crate) fn history_path(project_id: i64) -> PathBuf`(`dozer_core::paths::state_dir()/db_query_history/<id>.json`);`load_history(&Path) -> Vec<HistoryEntry>`;`push_history(&Path, HistoryEntry) -> std::io::Result<()>`;`clear_history(&Path) -> std::io::Result<()>`;`is_sensitive(sql: &str) -> bool`;`QueryState.history_open: bool`;`Message::HistoryToggle(usize)`、`HistoryPick(usize, usize)`、`HistoryClear(usize)`。

- [ ] **Step 1: 写失败测试**(全部用 tempdir 路径)

```rust
assert!(is_sensitive("CREATE USER a IDENTIFIED BY 'x'"));
assert!(is_sensitive("alter role a with PASSWORD 'x'"));
// 推 205 条不同语句后 len == 200,最新的在最前
// 连续推两条相同 SQL,len == 1
// 敏感语句推入后 len 不变
// 文件内容写成 "{oops" 时 load_history 返回空,再 push 后 len == 1
// unix:文件权限 mode & 0o777 == 0o600
```

- [ ] **Step 2: 确认失败**
- [ ] **Step 3: 实现** — 在 `QueryResult` 落地处记录(成功与失败都记);写失败进 `outbox`,日志不带 SQL。"历史"按钮把结果区换成列表(时间、数据源、成败、SQL 首两行),点击填回编辑器并关闭列表,不执行;列表顶部有"清空"。
- [ ] **Step 4: 通过**
- [ ] **Step 5: Commit** — `feat(database): per-project query history`

### Task 10: 数据源卡片与表名过滤

**Files:**
- Create: `db/cards.rs`;Modify: `db/mod.rs`、`db/view.rs`(删 `source_tree_node` 的头部,`view` 加过滤框)、`db/state.rs`、`db/update.rs`、`app/update/database_ui.rs`

**Interfaces:**
- Produces: `pub(crate) fn source_address(source: &DataSource) -> String`;`pub(crate) fn filtered_rows<'a>(state: &'a SchemaState, driver: DriverKind, filter: &str) -> Vec<SchemaRow<'a>>`(空过滤等同 `tree_rows`;有过滤时命中的 schema 视为展开,不改 `expanded_schemas`);`WorkspaceState.tree_filter: String`、`hover_action: Option<(String, u8)>`;`Message::TreeFilterChanged(String)`、`SourceHoverAction(Option<(String, u8)>)`。

- [ ] **Step 1: 写失败测试**

```rust
assert_eq!(source_address(&pg_source()), "blog@10.0.0.3:5432/coral");
assert_eq!(source_address(&uri_source("postgres://u:secret@h/db")), "postgres://h/db");
assert_eq!(source_address(&sqlite_source("/tmp/a.db")), "/tmp/a.db");
// filtered_rows(state, Postgres, "POST") 只含 public 节点与 blog_post;state.expanded_schemas 不变
// 过滤为 "" 时与 tree_rows 行数一致
```

- [ ] **Step 2: 确认失败**
- [ ] **Step 3: 实现** — 卡片照 `ssh.rs::host_card`:名称 + 驱动名、地址、状态行、右对齐图标按钮(新查询、测试、刷新、编辑、删除;Mongo 无新查询,未展开时刷新不可点),点卡片空白处发 `ToggleSourceExpanded`,保留右键菜单。删掉原来的"+ 新查询"文字按钮。有数据源展开时显示过滤框(id `db-tree-filter`);树行加悬停底色。
- [ ] **Step 4: 通过**
- [ ] **Step 5: Commit** — `feat(database): data source cards and table filter`

### 收尾

- [ ] `cargo test -p dozer-app database`、`cargo test -p dozer-app`、`cargo clippy -p dozer-app --all-targets`、`cargo clippy -p dozer-app --all-targets --features cef-browser`、`cargo fmt`、`scripts/check-log-scope.sh` 全过。改了 `window_events.rs`,所以要带 CEF feature 再跑一次。
- [ ] 人工验收按 spec"测试与验收"一节;没做的项如实列出。
