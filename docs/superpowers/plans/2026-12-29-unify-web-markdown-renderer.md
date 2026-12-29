# 网页端 Markdown 渲染器统一 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 任务详情、群聊、会话、记忆四个网页共用一套 marked + DOMPurify 渲染与消毒规则。

**Architecture:** `crates/dozer-ui/web/markdown.ts` 改为工厂函数，`marked` 与 `DOMPurify` 由各页面包注入（该文件在任何 npm 包之外，直接 import 第三方库时 `node --test` 解析不到；现有的 `h` 注入是同一做法）。页面间的差异只用两个选项表达。

**Tech Stack:** TypeScript、marked 18.0.14、DOMPurify 3.4.16、jsdom（仅测试）、esbuild、Preact。

**Spec:** 无单独 spec；裁决见 Todo #464（统一到任务详情那套，接受显示变化）。

## Global Constraints

- 版本钉定：`marked` `18.0.14`、`dompurify` `3.4.16`，四个包一致。
- 消毒配置沿用任务详情现值：`USE_PROFILES: { html: true }`；`FORBID_TAGS`: style script form input button textarea select img iframe object embed link meta；`FORBID_ATTR`: style srcset src onerror onload。
- 任何页面的输出都不得带 `href`、`target`。
- 不放宽任何页面的 CSP。
- 任务详情页的显示与行为不变（含原始 HTML 的处理、`data-path` 点击）。
- `assets/` 下的产物与源码同一个提交（改完 `npm run build`）。
- 不涉及文件预览（flyfish）的 Markdown 渲染。

## 两个选项（其余规则四页相同）

| 选项 | 任务详情 | 群聊 / 会话 / 记忆 | 原因 |
|---|---|---|---|
| `breaks` | `false` | `true` | 这三页现在单个换行就换行 |
| `plain` | `false` | `true` | 见下 |

`plain: true` 表示没有点击处理的只读页面：

- 原始 HTML **转义后按文字显示**。交给 DOMPurify 处理会让正文里的 `Vec<u8>`、`Option<T>` 之类直接消失。
- 链接显示为 `文字 (网址)` 纯文本；网址与文字相同时只显示一次。否则现在看得见的网址会丢。
- 图片显示为原文 `![说明](网址)`。
- 不打 `data-path`。

## Review Focus

- 正文里不在代码块中的尖括号（`Vec<u8>`、`<T>`）：群聊、会话、记忆页要原样看得见（Task 1 测试）。
- 中文紧挨强调符号（`这是**重点。**然后`）：CommonMark 边界规则可能显示出星号。记录实际表现，若漏出星号在验收时告知用户，不在本计划内改解析规则（Task 1 测试）。
- 群聊流式输出到一半的代码围栏和表格：不报错，围栏内容按代码显示（Task 2 现有测试保留）。
- 很宽的表格：横向滚动，不撑破气泡（Task 2 人工验收）。
- `javascript:` 链接与带引号逃逸的文本：输出里没有 `href`、没有可执行节点（Task 1 测试）。

---

### Task 1: 共享渲染器，任务详情先接入

**Files:**
- Create: `crates/dozer-ui/web/sanitized-markdown.ts`
- Modify: `crates/dozer-panel-todo/web/todo-detail/src/markdown.ts`、`package.json`
- Test: `crates/dozer-panel-todo/web/todo-detail/src/markdown.test.ts`（新建）
- Modify: `crates/dozer-panel-todo/assets/todo-detail/index.html`（构建产物）

旧的 `dozer-ui/web/markdown.ts` 在 Task 3 删除，期间两个文件并存，每个任务结束时都能构建。

**Interfaces:**
- Produces:

```ts
export interface MarkdownDeps { marked: MarkedLike; purify: PurifyLike }
export interface MarkdownOptions {
  breaks: boolean;
  plain: boolean;
  /** plain 为 false 时用:从链接 href 或行内代码里认出本地路径。 */
  pathRefs?: { href(v: string): PathRef | null; code(v: string): PathRef | null };
}
export interface PathRef { path: string; line: number | null }
export function createMarkdownRenderer(deps: MarkdownDeps, options: MarkdownOptions): (source: string) => string;
```

`MarkedLike` / `PurifyLike` 只声明实际用到的方法。DOMPurify 的钩子和 marked 的实例配置在首次渲染时安装，不在模块加载时（无 DOM 时导入不能抛错）。

- [ ] **Step 1: 装测试依赖** — Run: `cd crates/dozer-panel-todo/web/todo-detail && npm install -D jsdom`

- [ ] **Step 2: 写失败测试**

测试里用 `DOMPurify(new JSDOM('').window)` 建实例传给工厂，`page` 为任务详情配置，`plain` 为只读页配置。

```ts
test('no href, no script, in either mode', () => {
  for (const r of [page, plain]) {
    const out = r('[x](javascript:alert(1)) <script>alert(1)</script> "><svg onload=alert(1)>');
    assert.doesNotMatch(out, /href=|<script|<svg[^>]*onload/i);
  }
});
test('plain keeps angle brackets visible', () => {
  assert.match(plain('返回 Vec<u8> 和 Option<T>'), /Vec&lt;u8&gt; 和 Option&lt;T&gt;/);
});
test('plain shows link urls and literal images', () => {
  assert.match(plain('[文档](https://a.example/x)'), /文档 \(https:\/\/a\.example\/x\)/);
  assert.match(plain('![图](https://a.example/p.png)'), /!\[图\]\(https:\/\/a\.example\/p\.png\)/);
  assert.doesNotMatch(plain('<img src=x onerror=alert(1)>'), /<img/i);
});
test('breaks only in plain mode', () => {
  assert.match(plain('甲\n乙'), /甲<br>\s*乙/);
  assert.doesNotMatch(page('甲\n乙'), /<br>/);
});
test('page mode marks local paths', () => {
  assert.match(page('看 `src/main.rs:42`'), /data-path="src\/main\.rs"[^>]*data-line="42"/);
});
test('cjk emphasis next to punctuation', () => {
  assert.match(plain('这是**重点**然后'), /<strong>重点<\/strong>/);
  console.log(plain('这是**重点。**然后'));   // 记录实际表现,见 Review Focus
});
```

- [ ] **Step 3: 确认失败** — Run: `npm test`，Expected: FAIL，找不到 `sanitized-markdown.ts`

- [ ] **Step 4: 实现工厂**

钩子逻辑从现有 `todo-detail/src/markdown.ts` 原样搬入。`plain` 用 marked 实例的 `renderer.html` / `link` / `image` 覆盖实现。本包 `markdown.ts` 缩成一次 `createMarkdownRenderer(..., { breaks: false, plain: false, pathRefs: { href: parseHref, code: parseCodeRef } })`，导出名 `renderMarkdown` 不变。

- [ ] **Step 5: 验证并构建**

Run: `npm test && npm run typecheck && npm run build`
Expected: 全部通过，`assets/todo-detail/index.html` 更新

- [ ] **Step 6: 提交** `refactor(web): shared sanitizing markdown renderer, used by task detail (todo #464)`

---

### Task 2: 群聊接入

**Files:**
- Modify: `crates/dozer-panel-group-chat/web/group-chat-content/src/markdown.ts`、`markdown.test.ts`、`styles.css`、`package.json`、`render-smoke.mjs`
- Modify: `crates/dozer-panel-group-chat/assets/group-chat-content/*`（构建产物）

**Interfaces:**
- Consumes: `createMarkdownRenderer`（`breaks: true, plain: true`）
- Produces: `renderMarkdown(src: string): string`、`escapeHtml` 签名不变，两个组件不改

- [ ] **Step 1: 装依赖** — Run: `npm install marked@18.0.14 dompurify@3.4.16 && npm install -D jsdom`（`package.json` 里去掉 `^`）

- [ ] **Step 2: 改测试**

安全类用例（原始 HTML 被转义、链接无锚点、引号逃逸、代码块原样、未闭合围栏、超长行、空输入、CRLF）保留断言意图，按 marked 的输出改期望。删掉两条旧规则断言：标题映射到 h3–h5；表格包 `.gc-table-wrap`。表格对齐改断言 `align="left"` / `align="right"`。

- [ ] **Step 3: 确认失败** — Run: `npm test`，Expected: 标题与表格用例 FAIL

- [ ] **Step 4: 实现**

`markdown.ts` 只剩工厂调用和 `escapeHtml`。`render-smoke.mjs` 在导入打包结果前设 `globalThis.window`（jsdom）。样式：`.gc-body h1`–`h6` 统一为现在 h3–h5 的样式；`.gc-body table` 改 `display: block; overflow-x: auto`，删 `.gc-table-wrap` 规则；`.gc-body p` 去掉 `white-space: pre-wrap`（`breaks` 已生成 `<br>`）；补 `blockquote`、`hr` 样式，取值照任务详情。

- [ ] **Step 5: 验证并构建** — Run: `npm test && npm run typecheck && npm run build`，Expected: PASS

- [ ] **Step 6: 提交** `refactor(web): group chat uses the shared markdown renderer (todo #464)`

---

### Task 3: 会话页与记忆页接入，删旧渲染器

**Files:**
- Modify: `crates/dozer-panel-conversations/web/review-trace/src/markdown.ts`、`markdown.test.ts`、`components/{Summary,Entry,TraceToggle}.tsx`、`styles.css`、`package.json`
- Modify: `crates/dozer-panel-project/web/memory-content/src/markdown.ts`、`App.tsx`、`styles.css`、`render-smoke.tsx`、`package.json`
- Delete: `crates/dozer-ui/web/markdown.ts`
- Modify: 两个包对应的 `assets/` 产物
- Modify: `CLAUDE.md`（群聊面板一条里“经转义渲染器”改为“经共享的消毒渲染器 `dozer-ui/web/sanitized-markdown.ts`，原始 HTML 按文字显示”）

**Interfaces:**
- Consumes: `createMarkdownRenderer`（`breaks: true, plain: true`）
- Produces: 两个包的 `renderMarkdown(text: string): string`（原来返回 `VNode[]`）；调用处改为 `<div class="md" dangerouslySetInnerHTML={{ __html: renderMarkdown(text) }} />`

- [ ] **Step 1: 装依赖** — 两个包各执行 Task 2 Step 1 的命令

- [ ] **Step 2: 改测试**

`review-trace/src/markdown.test.ts` 删掉针对 `renderInlineMarkdown` / `escapeHtml` / `md-*` class 的用例（解析细节归 marked），保留：下划线标识符原样（`total_chars`）、行内代码不二次解析、尖括号不成标签、表格、无分隔行的竖线不成表。`memory-content` 的 `render-smoke.tsx` 保留“标签必须被转义”的断言。

- [ ] **Step 3: 确认失败** — Run: `npm test`，Expected: FAIL（返回类型与输出不符）

- [ ] **Step 4: 实现**

样式：`.md-p` / `.md-h*` / `.md-list` / `.md-table` / `.md-code-block` 选择器改为 `.md p` / `.md h1`–`h6` / `.md ul, .md ol` / `.md table` / `.md pre`，取值不变；`.md p` 去掉 `white-space: pre-wrap`；补 `blockquote`、`hr`。`.summary-body .md-table td` 同步改。删除旧共享文件后全仓 `rg "dozer-ui/web/markdown"` 应无结果。

- [ ] **Step 5: 验证并构建**

Run: 四个包各 `npm test && npm run typecheck && npm run build`，然后仓库根 `cargo test -p dozer-panel-conversations -p dozer-panel-group-chat -p dozer-panel-todo -p dozer-panel-project`
Expected: 全部 PASS（含 CSP 断言）

- [ ] **Step 6: 提交** `refactor(web): transcript and memory pages use the shared markdown renderer (todo #464)`

---

## 人工验收

用同一段正文（标题、列表、嵌套列表、表格、代码块、引用、链接、图片、`Vec<u8>`）分别看四个页面：任务详情与改动前一致；另外三页标题大小、段间距与改动前相近，网址可见，尖括号可见。群聊里再看一次 agent 流式回复和超宽表格。
