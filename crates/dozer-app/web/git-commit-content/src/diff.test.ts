import test from 'node:test';
import assert from 'node:assert/strict';
import { pairHunkLines, splitFileLines } from './diff.ts';
import type { DiffLine } from './types.ts';

const line = (
  kind: DiffLine['kind'],
  oldNo: number | null,
  newNo: number | null,
  text: string,
): DiffLine => ({ kind, old_no: oldNo, new_no: newNo, text, truncated: false });

test('pairs removed and added lines side by side', () => {
  const rows = pairHunkLines([
    line('context', 1, 1, 'same'),
    line('removed', 2, null, 'old a'),
    line('removed', 3, null, 'old b'),
    line('added', null, 2, 'new a'),
    line('context', 4, 3, 'tail'),
  ]);
  assert.equal(rows.length, 4);
  assert.equal(rows[0].left?.line.text, 'same');
  assert.equal(rows[0].right?.line.text, 'same');
  assert.equal(rows[1].left?.line.text, 'old a');
  assert.equal(rows[1].right?.line.text, 'new a');
  assert.equal(rows[2].left?.line.text, 'old b');
  assert.equal(rows[2].right, null);
  assert.equal(rows[3].left?.kind, 'context');
});

test('pairs pure additions with empty left side', () => {
  const rows = pairHunkLines([line('added', null, 1, 'first')]);
  assert.equal(rows.length, 1);
  assert.equal(rows[0].left, null);
  assert.equal(rows[0].right?.kind, 'added');
});

test('keeps no-newline markers as their own row', () => {
  const rows = pairHunkLines([
    line('context', 1, 1, 'a'),
    line('no_newline', null, null, '\\ No newline at end of file'),
  ]);
  assert.equal(rows.length, 2);
  assert.equal(rows[1].noNewline, true);
  assert.equal(rows[1].text, '\\ No newline at end of file');
});

test('splits file lines consistently with Rust line counts', () => {
  assert.deepEqual(splitFileLines(''), []);
  assert.deepEqual(splitFileLines('a\nb\n'), ['a', 'b']);
  assert.deepEqual(splitFileLines('a\nb'), ['a', 'b']);
});
