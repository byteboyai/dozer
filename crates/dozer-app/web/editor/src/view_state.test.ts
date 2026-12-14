import test from 'node:test';
import assert from 'node:assert/strict';
import { firstVisibleLine, visibleLines, type ScrolledView } from './view_state.ts';

/**
 * 每行 20px、无折行的假视图;`scrolled` 是滚过文档顶部的像素数,`height` 是可视高度。
 * `folded` 是一个折叠块:它只占一行高,却覆盖多行(这里行号 = 偏移 + 1)。
 */
function view(scrolled: number, height = 400, folded?: { row: number; lines: number }): ScrolledView {
  const documentTop = 100 - scrolled;
  return {
    documentTop,
    scrollDOM: { getBoundingClientRect: () => ({ top: 100, bottom: 100 + height }) },
    lineBlockAtHeight: (at) => {
      const row = Math.max(0, Math.floor(at / 20));
      const extra = folded && row > folded.row ? folded.lines - 1 : 0;
      const from = row + extra;
      const to = folded && row === folded.row ? from + folded.lines - 1 : from;
      return { from, to };
    },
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

test('the visible range holds only the lines on screen', () => {
  // 400px 高、20px 一行:正好 20 行。渲染范围(屏幕外预渲染的部分)不算。
  assert.deepEqual(visibleLines(view(103 * 20)), { first: 104, last: 123 });
});

test('a partly visible last line is counted', () => {
  assert.deepEqual(visibleLines(view(103 * 20 + 12)), { first: 104, last: 124 });
});

test('a sub-pixel sliver at the bottom is not a visible line', () => {
  assert.deepEqual(visibleLines(view(103 * 20 + 0.5)), { first: 104, last: 123 });
});

test('a folded block on the last row reports the last line it covers', () => {
  assert.deepEqual(visibleLines(view(0, 400, { row: 19, lines: 30 })), { first: 1, last: 49 });
});

test('a view with no height reports its first line only', () => {
  assert.deepEqual(visibleLines(view(103 * 20, 0)), { first: 104, last: 104 });
});
