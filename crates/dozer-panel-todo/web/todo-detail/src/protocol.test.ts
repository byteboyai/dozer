import test from 'node:test';
import { readFileSync } from 'node:fs';
import assert from 'node:assert/strict';
import { checkEdit, cursorName, encodeCursor, encodeEvent, fillCount, isDisputed, lineWindow, linkGroups, parseCodeRef, parseHref, parsePathRef, hasRelatedWork, verdictMark } from './protocol.ts';

const linkLabels = { linksConfirmed: 'Commits', linksReviewed: 'Reviewed', linksPossible: 'Maybe' };

test('checkEdit trims, rejects empty and unchanged text', () => {
  assert.deepEqual(checkEdit('  新内容  ', '旧内容', 100), { ok: true, text: '新内容' });
  assert.deepEqual(checkEdit('   ', '旧内容', 100), { ok: false, reason: 'empty' });
  assert.deepEqual(checkEdit(' 旧内容 ', '旧内容', 100), { ok: false, reason: 'unchanged' });
});

test('checkEdit counts characters, not UTF-16 units', () => {
  assert.deepEqual(checkEdit('😀😀', 'x', 2), { ok: true, text: '😀😀' });
  assert.deepEqual(checkEdit('😀😀😀', 'x', 2), { ok: false, reason: 'too_long' });
});

test('parsePathRef accepts relative paths and optional line', () => {
  assert.deepEqual(parsePathRef('src/main.ts:42'), { path: 'src/main.ts', line: 42 });
  assert.deepEqual(parsePathRef('README.md'), { path: 'README.md', line: null });
});

test('parsePathRef rejects http(s), absolute, traversal and ~', () => {
  assert.equal(parsePathRef('https://example.com/x'), null);
  assert.equal(parsePathRef('/etc/passwd'), null);
  assert.equal(parsePathRef('../secret'), null);
  assert.equal(parsePathRef('~/dotfiles'), null);
  assert.equal(parsePathRef(''), null);
});

test('cursor and event encodings match what the host parses', () => {
  assert.equal(cursorName('button'), 'pointer');
  assert.equal(cursorName('text'), 'text');
  assert.equal(encodeCursor('pointer'), '{"kind":"cursor","value":"pointer"}');
  assert.equal(
    encodeEvent({ kind: 'edit_text', id: 7, text: 'a' }),
    '{"kind":"edit_text","id":7,"text":"a"}',
  );
  assert.equal(encodeEvent({ kind: 'close' }), '{"kind":"close"}');
});

test('paths with Chinese names, spaces and encoded hrefs are recognised', () => {
  assert.deepEqual(parsePathRef('docs/设计（二）.md:3'), { path: 'docs/设计（二）.md', line: 3 });
  assert.deepEqual(parseHref('docs/%E8%AE%BE%E8%AE%A1%20a.md'), { path: 'docs/设计 a.md', line: null });
  assert.deepEqual(parseHref('main.rs:42'), { path: 'main.rs', line: 42 });
  assert.equal(parseHref('mailto:a@b.c'), null);
  assert.equal(parseHref('#anchor'), null);
});

test('inline code only counts when it looks like a path', () => {
  assert.deepEqual(parseCodeRef('src/lib'), { path: 'src/lib', line: null });
  assert.deepEqual(parseCodeRef('README.md'), { path: 'README.md', line: null });
  assert.equal(parseCodeRef('parsePathRef'), null);
  assert.equal(parseCodeRef('cargo test'), null);
});

test('lineWindow keeps the target line inside the rendered range', () => {
  assert.deepEqual(lineWindow(10, null, 100), [0, 10]);
  assert.deepEqual(lineWindow(1000, null, 100), [0, 100]);
  assert.deepEqual(lineWindow(1000, 500, 100), [449, 549]);
  assert.deepEqual(lineWindow(1000, 1000, 100), [900, 1000]);
});

test('no links means no section', () => {
  assert.deepEqual(linkGroups(null, linkLabels), []);
  assert.deepEqual(linkGroups(undefined, linkLabels), []);
});

test('confirmed and possible commits stay in separate groups', () => {
  const groups = linkGroups(
    {
      sessions: [],
      reviewed: [{ sha: 'r', short: 'r', summary: 'u', files: 1 }],
      rejected: [{ sha: 'x', short: 'x', summary: 'v', files: 1 }],
      confirmed: [{ sha: 'a', short: 'a', summary: 's', files: 2 }],
      possible: [{ sha: 'b', short: 'b', summary: 't', files: 1 }],
      uncommitted: 3,
      error: null,
    },
    linkLabels,
  );
  assert.deepEqual(
    groups.map((g) => [g.title, g.commits.map((c) => c.sha)]),
    [
      ['Commits', ['a']],
      ['Reviewed', ['r']],
      ['Maybe', ['b']],
    ],
  );
});

test('count labels are filled in', () => {
  assert.equal(fillCount('{count} files', 2), '2 files');
});

// 提交说明与复核理由都是不可信文本:关联区只许按文本节点写。
test('the related-work section never writes HTML', () => {
  const source = readFileSync(new URL('./main.ts', import.meta.url), 'utf8');
  const block = source.slice(source.indexOf('function commitRows'), source.indexOf('function textEl'));
  assert.ok(block.includes('review.reason'));
  assert.ok(!/innerHTML|insertAdjacentHTML|outerHTML/.test(block));
});

test('only a tagged commit judged unrelated is disputed', () => {
  const commit = (belongs: boolean) => ({
    sha: 'a', short: 'a', summary: 's', files: 1,
    review: { belongs, reason: 'r', agent: 'codex', self_review: false },
  });
  const no = commit(false);
  const yes = commit(true);
  const bare = { sha: 'b', short: 'b', summary: 't', files: 1, review: null };
  const links = {
    sessions: [], confirmed: [no, yes, bare], reviewed: [], possible: [], rejected: [commit(false)],
    uncommitted: null, error: null,
  };
  assert.deepEqual([no, yes, bare, links.rejected[0]].map((c) => isDisputed(links, c)), [true, false, false, false]);
});

test('verdictMark covers the three verdicts', () => {
  assert.deepEqual((['met', 'unmet', 'unclear'] as const).map(verdictMark), ['✓', '✗', '?']);
});

test('a requirement review alone does not open the related-work block', () => {
  const none = { sessions: [], confirmed: [], possible: [], reviewed: [], rejected: [], uncommitted: 0, error: null };
  assert.equal(hasRelatedWork(none), false);
  assert.equal(hasRelatedWork({ ...none, sessions: [{ agent: 'a', started_ms: 1, ended_ms: null, conversation_id: null }] }), true);
  assert.equal(hasRelatedWork({ ...none, uncommitted: 2 }), true);
});

test('requirement text is never set as HTML', () => {
  const source = readFileSync(new URL('./main.ts', import.meta.url), 'utf8');
  const body = source.split('function requirementsBlock')[1]?.split('\n}\n')[0];
  assert.ok(body, 'requirementsBlock exists');
  assert.ok(!body.includes('innerHTML'));
});
