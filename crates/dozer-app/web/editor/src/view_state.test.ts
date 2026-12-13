import test from 'node:test';
import assert from 'node:assert/strict';
import { firstVisibleLine, type ScrolledView } from './view_state.ts';

/** 每行 20px、无折行的假视图;`scrolled` 是滚过文档顶部的像素数。 */
function view(scrolled: number): ScrolledView {
  const documentTop = 100 - scrolled;
  return {
    documentTop,
    scrollDOM: { getBoundingClientRect: () => ({ top: 100 }) },
    lineBlockAtHeight: (height) => ({ from: Math.max(0, Math.floor(height / 20)) }),
    state: { doc: { lineAt: (pos) => ({ number: pos + 1 }) } },
  };
}

test('the first visible line comes from the scroll position', () => {
  assert.equal(firstVisibleLine(view(0)), 1);
  assert.equal(firstVisibleLine(view(103 * 20)), 104);
});

test('a line aligned to the top survives sub-pixel rounding', () => {
  // 还原后滚动位置常常差零点几像素;不能因此退回上一行,否则每次重读爬一行。
  assert.equal(firstVisibleLine(view(103 * 20 - 0.5)), 104);
});

test('a partly scrolled line is still the first one', () => {
  assert.equal(firstVisibleLine(view(103 * 20 + 12)), 104);
});
