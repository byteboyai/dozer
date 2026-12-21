import test from 'node:test';
import assert from 'node:assert/strict';
import { boardColumns, canDropInto, dropTarget } from './board.ts';
import { card } from './fixtures.ts';

test('boardColumns groups by state and keeps order', () => {
  const c = boardColumns([
    card(1, 'a'),
    card(2, 'b', { state: 'done', segment: 'done' }),
    card(3, 'c'),
    card(4, 'd', { state: 'in_progress' }),
  ]);
  assert.deepEqual(c.pending.map((i) => i.id), [1, 3]);
  assert.deepEqual(c.done.map((i) => i.id), [2]);
  assert.deepEqual(c.in_progress.map((i) => i.id), [4]);
  assert.deepEqual(c.suspended, []);
});

test('in progress column rejects drops', () => {
  assert.equal(canDropInto('in_progress'), false);
  assert.equal(canDropInto('done'), true);
});

test('dropTarget', () => {
  assert.equal(dropTarget('pending', 'done'), 'done');
  assert.equal(dropTarget('in_progress', 'suspended'), 'suspended');
  assert.equal(dropTarget('pending', 'pending'), null);
  assert.equal(dropTarget('pending', 'in_progress'), null);
  assert.equal(dropTarget('pending', null), null);
});

test('board column order puts suspended left of pending', async () => {
  const { BOARD_STATES } = await import('./board.ts');
  assert.deepEqual(BOARD_STATES, ['suspended', 'pending', 'in_progress', 'done']);
});
