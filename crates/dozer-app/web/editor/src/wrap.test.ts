import test from 'node:test';
import assert from 'node:assert/strict';
import { LONG_LINE_SOFT_WRAP_CHARS, needsSoftWrap } from './wrap.ts';

test('normal code files with many short lines do not enable soft wrap', () => {
  const text = Array.from({ length: 5000 }, (_, i) => `let x${i} = ${i};`).join('\n');
  assert.equal(needsSoftWrap(text), false);
});

test('a line longer than the threshold enables soft wrap', () => {
  const text = `short\n${'x'.repeat(LONG_LINE_SOFT_WRAP_CHARS + 1)}\nshort`;
  assert.equal(needsSoftWrap(text), true);
});

test('exactly the threshold is still considered normal', () => {
  assert.equal(needsSoftWrap('x'.repeat(LONG_LINE_SOFT_WRAP_CHARS)), false);
});

test('a huge single line without newline enables soft wrap', () => {
  assert.equal(needsSoftWrap('x'.repeat(512 * 1024)), true);
});
