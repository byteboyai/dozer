import test from 'node:test';
import assert from 'node:assert/strict';
import { render } from 'preact-render-to-string';
import { App } from './components/App.tsx';
import { CommitDetailView } from './components/CommitDetailView.tsx';
import { FileView } from './components/FileView.tsx';
import { setLocale } from './i18n.ts';
import type { CommitDetail, Payload } from './types.ts';

const NOW = 1_800_000_000;

const detail = (over: Partial<CommitDetail> = {}): CommitDetail => ({
  id: '0123456789abcdef0123456789abcdef01234567',
  short_id: '0123456',
  title: 'Fix the login flow',
  body: 'Details line one\nline two',
  author_name: 'Alice Smith',
  author_email: 'alice@example.com',
  time_unix: NOW - 3 * 3600,
  parents: [
    { id: 'a'.repeat(40), short_id: 'aaaaaaa' },
    { id: 'b'.repeat(40), short_id: 'bbbbbbb' },
  ],
  refs: { branches: ['main'], tags: ['v1.0'], truncated: false },
  additions: 5,
  deletions: 2,
  total_files: 1,
  tasks: [],
  files: [
    {
      path: 'src/main.rs',
      old_path: null,
      status: 'modified',
      additions: 5,
      deletions: 2,
      expandable: false,
      expand_error: null,
      body: {
        kind: 'hunks',
        hunks: [
          {
            header: '@@ -1,2 +1,2 @@',
            lines: [
              { kind: 'context', old_no: 1, new_no: 1, text: 'fn main() {', truncated: false },
              { kind: 'removed', old_no: 2, new_no: null, text: 'println!("old");', truncated: false },
              { kind: 'added', old_no: null, new_no: 2, text: 'println!("new");', truncated: false },
            ],
          },
        ],
      },
    },
  ],
  ...over,
});

const payload = (over: Partial<Payload> = {}): Payload => ({
  mode: 'split',
  selected_file: null,
  view: { kind: 'ready', detail: detail() },
  full_file: null,
  ...over,
});

test.beforeEach(() => setLocale('zh-CN'));

test('renders the GitLab-like commit detail layout', () => {
  const html = render(<App payload={payload()} />);
  assert.match(html, /Fix the login flow/);
  assert.match(html, /Details line one/);
  assert.match(html, /查看文件 @0123456/);
  assert.match(html, /并排/);
  assert.match(html, /内嵌/);
  assert.match(html, /正在显示/);
  assert.match(html, /1 个修改的文件/);
  assert.match(html, /合并提交；当前差异相对第一父提交 aaaaaaa 显示/);
  assert.match(html, /main/);
  assert.match(html, /v1\.0/);
  assert.match(html, /src\/main\.rs/);
  assert.match(html, /@@ -1,2 \+1,2 @@/);
  assert.match(html, /println!\(/);
});

test('split mode pairs removed and added rows', () => {
  const html = render(
    <CommitDetailView
      detail={detail()}
      mode="split"
      selectedFile={null}
      revision={1}
     
      onOpenFile={() => {}}
    />,
  );
  assert.match(html, /class="split-row"/);
  assert.match(html, /split-half left is-removed/);
  assert.match(html, /split-half right is-added/);
});

test('inline mode shows old/new line number columns', () => {
  const html = render(
    <CommitDetailView
      detail={detail()}
      mode="inline"
      selectedFile="src/main.rs"
      revision={1}
     
      onOpenFile={() => {}}
    />,
  );
  assert.match(html, /diff-line inline is-removed/);
  assert.match(html, /diff-line inline is-added/);
  assert.match(html, /file-card is-selected/);
});

test('renames show old path -> new path and deferred files have expand', () => {
  const d = detail({
    total_files: 2,
    files: [
      {
        path: 'new.txt',
        old_path: 'old.txt',
        status: 'renamed',
        additions: 0,
        deletions: 0,
        expandable: false,
        expand_error: null,
        body: { kind: 'hunks', hunks: [] },
      },
      {
        path: 'huge.txt',
        old_path: null,
        status: 'modified',
        additions: 10,
        deletions: 1,
        expandable: true,
        expand_error: null,
        body: { kind: 'deferred' },
      },
    ],
  });
  const html = render(<App payload={payload({ view: { kind: 'ready', detail: d } })} />);
  assert.match(html, /old\.txt/);
  assert.match(html, /new\.txt/);
  assert.match(html, /内容无变化/);
  assert.match(html, /展开/);
});

test('untracked malicious content is rendered as escaped text', () => {
  const evil = '<script>alert(1)</script>';
  const d = detail({
    title: evil,
    body: `<img src=x onerror=alert(1)>`,
    files: [
      {
        path: `src/${evil}.rs`,
        old_path: null,
        status: 'added',
        additions: 1,
        deletions: 0,
        expandable: false,
        expand_error: null,
        body: {
          kind: 'hunks',
          hunks: [
            {
              header: '@@ -0,0 +1,1 @@',
              lines: [
                { kind: 'added', old_no: null, new_no: 1, text: evil, truncated: false },
              ],
            },
          ],
        },
      },
    ],
  });
  const html = render(
    <App payload={payload({ view: { kind: 'ready', detail: d } })} />,
  );
  assert.ok(html.includes('&lt;script'), html);
  assert.ok(html.includes('&lt;img'), html);
  assert.ok(!html.includes('<script>alert(1)'));
  assert.ok(!html.includes('<img src=x'));
});

test('full file view renders numbered text and explains binary/oversized', () => {
  const text = render(
    <FileView
      view={{
        kind: 'text',
        path: 'a.txt',
        text: 'one\ntwo\nthree\n',
        truncated: true,
        shown_lines: 3,
        total_lines: 9,
      }}
      path="a.txt"
      shortId="0123456"
      onBack={() => {}}
    />,
  );
  assert.match(text, /返回提交/);
  assert.match(text, /仅显示前 3 行，共 9 行/);
  assert.match(text, /one/);
  assert.match(text, /three/);

  const binary = render(
    <FileView
      view={{ kind: 'binary', path: 'a.bin' }}
      path="a.bin"
      shortId="0123456"
      onBack={() => {}}
    />,
  );
  assert.match(binary, /二进制文件/);
  const big = render(
    <FileView
      view={{ kind: 'too_large', path: 'a.bin', bytes: 12345 }}
      path="a.bin"
      shortId="0123456"
      onBack={() => {}}
    />,
  );
  assert.match(big, /12345/);
});

test('long lines wrap line text in scrollable inner spans with a per-file scrollbar', () => {
  const long = 'x'.repeat(400);
  const d = detail({
    files: [
      {
        path: 'a.txt',
        old_path: null,
        status: 'modified',
        additions: 1,
        deletions: 1,
        expandable: false,
        expand_error: null,
        body: {
          kind: 'hunks',
          hunks: [
            {
              header: '@@ -1 +1 @@',
              lines: [
                { kind: 'removed', old_no: 1, new_no: null, text: long, truncated: false },
                { kind: 'added', old_no: null, new_no: 1, text: long, truncated: false },
              ],
            },
          ],
        },
      },
    ],
  });
  for (const mode of ['split', 'inline'] as const) {
    const html = render(
      <CommitDetailView
        detail={d}
        mode={mode}
        selectedFile={null}
        revision={1}
       
        onOpenFile={() => {}}
      />,
    );
    assert.match(html, /class="line-text"/);
    assert.match(html, /class="line-text-inner"/);
    assert.match(html, /class="hunk-header-inner"/);
    assert.match(html, /class="hscroll-bar"/);
    assert.match(html, /class="hscroll-inner"/);
  }
  const fileHtml = render(
    <FileView
      view={{ kind: 'text', path: 'a.txt', text: `${long}\n`, truncated: false, shown_lines: 1, total_lines: 1 }}
      path="a.txt"
      shortId="0123456"
      onBack={() => {}}
    />,
  );
  assert.match(fileHtml, /class="line-text-inner"/);
  assert.match(fileHtml, /class="hscroll-bar"/);
});

test('file history view renders a single split diff with the shared diff styles', () => {
  const html = render(
    <App
      payload={payload({
        mode: 'split',
        view: {
          kind: 'file_diff',
          path: 'src/main.rs',
          short_id: '0123456',
          body: {
            kind: 'hunks',
            hunks: [
              {
                header: '@@ -1,2 +1,2 @@',
                lines: [
                  { kind: 'context', old_no: 1, new_no: 1, text: 'fn main() {', truncated: false },
                  { kind: 'removed', old_no: 2, new_no: null, text: 'old();', truncated: false },
                  { kind: 'added', old_no: null, new_no: 2, text: 'new();', truncated: false },
                ],
              },
            ],
          },
        },
      })}
     
    />,
  );
  assert.match(html, /class="file-card file-diff-card"/);
  assert.match(html, /class="split-row"/);
  assert.match(html, /@@ -1,2 \+1,2 @@/);
  assert.match(html, /new\(\)/);
});

test('empty/loading/error placeholder states', () => {
  assert.match(
    render(<App payload={payload({ view: { kind: 'empty' } })} />),
    /选择一个提交查看改动/,
  );
  assert.match(
    render(
      <App
        payload={payload({ view: { kind: 'loading', commit: 'x', short_id: 'abcdef1' } })}
      />,
    ),
    /正在加载提交 abcdef1/,
  );
  assert.match(
    render(<App payload={payload({ view: { kind: 'error', message: 'boom' } })} />),
    /boom/,
  );
});

test('the header the app draws natively is not repeated in the page', () => {
  setLocale('zh-CN');
  const html = render(
    <CommitDetailView
      detail={detail()}
      mode="split"
      selectedFile={null}
      revision={1}
      onOpenFile={() => {}}
    />,
  );
  for (const gone of ['author-row', 'avatar', 'commit-meta-row', 'Alice Smith']) {
    assert.ok(!html.includes(gone), gone);
  }
  assert.match(html, /class="commit-title"/);
  // 父提交链接跟分支标签同一行。
  assert.match(html, /class="refs-row"[\s\S]*ref-chip branch[\s\S]*class="parents"/);
});

test('related tasks are grouped and labelled', () => {
  const html = render(
    <CommitDetailView
      detail={detail({
        tasks: [
          { id: 12, title: '修登录', state: 'review', possible: false, verdict: null, by_review_only: false },
          { id: 13, title: '另一件', state: 'in_progress', possible: true, verdict: null, by_review_only: false },
        ],
      })}
      mode="split"
      selectedFile={null}
      revision={1}
      onOpenFile={() => {}}
    />,
  );
  assert.match(html, /关联任务/);
  assert.match(html, /#12/);
  assert.match(html, /待验收/);
  assert.match(html, /同一时段，可能无关[\s\S]*#13/);
});

test('agent verdicts get their own group and label', () => {
  const task = (id: number, possible: boolean, verdict: boolean | null, by_review_only: boolean) => ({
    id, title: 't', state: 'review' as const, possible, verdict, by_review_only,
  });
  const html = render(
    <CommitDetailView
      detail={detail({
        tasks: [task(12, false, false, false), task(13, true, true, false), task(14, false, true, true), task(15, true, false, false)],
      })}
      mode="split"
      selectedFile={null}
      revision={1}
      onOpenFile={() => {}}
    />,
  );
  const [confirmed, rest] = html.split('agent 复核</h3>');
  assert.match(confirmed, /#12[\s\S]*复核：无关/);
  assert.match(rest, /#13[\s\S]*#14/);
  assert.match(rest, /同一时段，可能无关[\s\S]*#15[\s\S]*复核：无关/);
});

test('a task is plain text when the app cannot open it', () => {
  const html = render(
    <CommitDetailView
      detail={detail({
        tasks: [{ id: 21, title: 't', state: 'done', possible: false, verdict: null, by_review_only: false, static_row: true }],
      })}
      mode="split"
      selectedFile={null}
      revision={1}
      onOpenFile={() => {}}
    />,
  );
  assert.match(html, /class="task-row static"[\s\S]*#21/);
  assert.doesNotMatch(html, /<button[^>]*task-row/);
});

test('the related tasks tab says so when there are none', () => {
  const html = render(<App payload={payload()} />);
  assert.match(html, /class="detail-tab active"[^>]*>提交详情/);
  assert.match(html, /暂无关联任务/);
});
