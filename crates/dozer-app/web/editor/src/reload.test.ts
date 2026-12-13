import test from 'node:test';
import assert from 'node:assert/strict';
import { reloadDecision } from './reload.ts';

test('a dirty buffer refuses the reload even when the text differs', () => {
  assert.equal(reloadDecision({ dirty: true, current: 'a', next: 'b' }), 'refuse');
});

test('a dirty buffer also refuses when the text looks unchanged', () => {
  // 脏缓冲连"看起来一样"也不替换:那会凭空重建状态、清掉撤销历史。
  assert.equal(reloadDecision({ dirty: true, current: 'a', next: 'a' }), 'refuse');
});

test('identical text keeps the editor state', () => {
  assert.equal(reloadDecision({ dirty: false, current: 'a', next: 'a' }), 'unchanged');
});

test('crlf_text_counts_as_unchanged', () => {
  assert.equal(
    reloadDecision({ dirty: false, current: 'one\ntwo\n', next: 'one\r\ntwo\r\n' }),
    'unchanged',
  );
});

test('a clean buffer takes the new text', () => {
  assert.equal(reloadDecision({ dirty: false, current: 'a', next: 'b' }), 'replace');
});
