import test from 'node:test';
import assert from 'node:assert/strict';
import { checkEdit, cursorName, encodeCursor, encodeEvent } from './protocol.ts';

test('checkEdit trims, rejects empty and unchanged text', () => {
  assert.deepEqual(checkEdit('  新内容  ', '旧内容', 100), { ok: true, text: '新内容' });
  assert.deepEqual(checkEdit('   ', '旧内容', 100), { ok: false, reason: 'empty' });
  assert.deepEqual(checkEdit(' 旧内容 ', '旧内容', 100), { ok: false, reason: 'unchanged' });
});

test('checkEdit counts characters, not UTF-16 units', () => {
  assert.deepEqual(checkEdit('😀😀', 'x', 2), { ok: true, text: '😀😀' });
  assert.deepEqual(checkEdit('😀😀😀', 'x', 2), { ok: false, reason: 'too_long' });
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
