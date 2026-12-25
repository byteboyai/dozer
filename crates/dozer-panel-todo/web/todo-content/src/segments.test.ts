import { card } from './fixtures.ts';
import test from 'node:test';
import assert from 'node:assert/strict';
import { splitSegments, formatNumber, limitDone } from './segments.ts';
import type { TodoCard } from './types.ts';

const c = (id: number, segment: TodoCard['segment']): TodoCard => ({
  id, text: `t${id}`, state: segment === 'done' ? 'done' : segment === 'paused' ? 'suspended' : 'pending',
  segment, plan_date: null, completed_label: null, category_id: null, category_name: null,
  assigned_agent: null, has_dispatch: false, created_by: null, updated_by: null,
});

test('splitSegments keeps open tasks mixed in order and done last', () => {
  const s = splitSegments([c(1, 'done'), c(2, 'active'), c(3, 'paused'), c(4, 'active'), c(5, 'done')]);
  assert.deepEqual(s.active.map((i) => i.id), [2, 3, 4]);
  assert.deepEqual(s.done.map((i) => i.id), [1, 5]);
});

test('blocked tasks sort to the top of the active segment, others keep order', () => {
  const b: TodoCard = { ...c(3, 'active'), state: 'blocked' };
  const s = splitSegments([c(1, 'active'), c(2, 'paused'), b, c(4, 'active')]);
  assert.deepEqual(s.active.map((i) => i.id), [3, 1, 2, 4]);
});

test('formatNumber pads to three digits', () => {
  assert.equal(formatNumber(1), '#001');
  assert.equal(formatNumber(42), '#042');
  assert.equal(formatNumber(1234), '#1234');
});

test('done tasks are newest first and capped, other segments untouched', () => {
  const done = (id: number, at?: number) => card(id, 't', { state: 'done', segment: 'done', completed_at_ms: at });
  const r = limitDone([card(9, 'a'), done(1, 100), done(2), done(3, 300), card(8, 'b')], 2);
  assert.deepEqual(r.shown.map((i) => i.id), [9, 8, 3, 1]);
  assert.equal(r.doneTotal, 3);
  assert.deepEqual(limitDone([done(2), done(1, 5)], 10).shown.map((i) => i.id), [1, 2]);
});
