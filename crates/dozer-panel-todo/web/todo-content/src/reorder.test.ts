import test from 'node:test';
import assert from 'node:assert/strict';
import { afterIdForSlot, moveToSlot, slotFromY, isNoopMove, reconcilePendingOrder, slotWithinGroup, afterIdForMove } from './reorder.ts';

// Review Focus 5
test('slot 0 means before everything -> after_id null', () => {
  assert.equal(afterIdForSlot([1, 2, 3], 3, 0), null);
});

test('after_id is the visible predecessor in the list without the dragged item', () => {
  // 拖 1 到 slot 2:剩余 [2,3],插在 3 之后?slot=2 → 前驱是 rest[1]=3
  assert.equal(afterIdForSlot([1, 2, 3], 1, 2), 3);
  assert.equal(afterIdForSlot([1, 2, 3], 1, 1), 2);
  assert.equal(afterIdForSlot([1, 2, 3], 3, 1), 1);
});

test('slot is clamped into range', () => {
  assert.equal(afterIdForSlot([1, 2, 3], 1, 99), 3);
  assert.equal(afterIdForSlot([1, 2, 3], 1, -5), null);
});

test('moveToSlot gives the preview order', () => {
  assert.deepEqual(moveToSlot([1, 2, 3], 3, 0), [3, 1, 2]);
  assert.deepEqual(moveToSlot([1, 2, 3], 1, 2), [2, 3, 1]);
});

test('dropping back at the original position is a no-op', () => {
  assert.equal(isNoopMove([1, 2, 3], 2, 1), true);
  assert.equal(isNoopMove([1, 2, 3], 2, 0), false);
});

test('slotFromY counts rows whose midpoint is above the pointer, excluding the dragged one', () => {
  const rects = [
    { id: 1, top: 0, bottom: 40 },
    { id: 2, top: 50, bottom: 90 },
    { id: 3, top: 100, bottom: 140 },
  ];
  assert.equal(slotFromY(rects, 1, 5), 0); // 在最上方
  assert.equal(slotFromY(rects, 1, 100), 1); // 越过 2 的中线(70)但没越过 3 的中线(120)
  assert.equal(slotFromY(rects, 1, 500), 2); // 越过所有
});

// 审阅 Important 2:放下后要保持预览顺序,直到权威推送到达,不能先弹回原位。
test('pending preview is kept while the server still reports the old order', () => {
  assert.deepEqual(reconcilePendingOrder([3, 1, 2], [1, 2, 3]), [3, 1, 2]);
});

test('pending preview settles (is dropped) once the server order matches it', () => {
  assert.equal(reconcilePendingOrder([3, 1, 2], [3, 1, 2]), null);
});

test('pending preview is dropped when the set of items changed (add/delete/complete)', () => {
  assert.equal(reconcilePendingOrder([3, 1, 2], [1, 2]), null);
  assert.equal(reconcilePendingOrder([3, 1, 2], [1, 2, 3, 4]), null);
});

test('no pending preview stays none', () => {
  assert.equal(reconcilePendingOrder(null, [1, 2, 3]), null);
});

// 受阻任务固定显示在最前(#400):存储顺序 [1,2,3],3 受阻,显示 [3,1,2]。
const stored = [1, 2, 3];
const visible = [3, 1, 2];
const blocked = new Set([3]);

test('a drag cannot cross the blocked / other boundary', () => {
  assert.equal(slotWithinGroup(visible, blocked, 2, 0), 1); // 普通任务拖到最上 → 停在受阻之后
  assert.equal(slotWithinGroup(visible, blocked, 3, 2), 0); // 受阻任务拖到下面 → 留在最前
});

test('dropping first among the non-blocked maps to the stored order', () => {
  // 把 2 拖到 1 前面:存储应变成 2,1,3 → after_id = null(放最前),而不是受阻的 3。
  assert.equal(afterIdForMove({ stored, visible, blocked, dragged: 2, slot: 1 }), null);
});

test('after_id stays the visible predecessor inside a group', () => {
  assert.equal(afterIdForMove({ stored, visible, blocked, dragged: 1, slot: 2 }), 2);
});

test('reordering among blocked tasks follows the stored order too', () => {
  const s = [1, 2, 3, 4];
  const v = [2, 4, 1, 3];
  const b = new Set([2, 4]);
  // 把 4 拖到 2 前面:落在存储里 2 的前一位(1)之后。
  assert.equal(afterIdForMove({ stored: s, visible: v, blocked: b, dragged: 4, slot: 0 }), 1);
});
