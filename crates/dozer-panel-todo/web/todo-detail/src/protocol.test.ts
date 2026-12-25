import test from 'node:test';
import assert from 'node:assert/strict';
import { checkEdit, cursorName, encodeCursor, encodeEvent, fillCount, lineWindow, linkGroups, parseCodeRef, parseHref, parsePathRef } from './protocol.ts';

const linkLabels = { linksConfirmed: 'Commits', linksPossible: 'Maybe' };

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
      ['Maybe', ['b']],
    ],
  );
});

test('count labels are filled in', () => {
  assert.equal(fillCount('{count} files', 2), '2 files');
});
