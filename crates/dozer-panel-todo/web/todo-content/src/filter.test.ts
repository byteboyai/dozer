import test from 'node:test';
import assert from 'node:assert/strict';
import { matchesDateRange, matchesSearch, visibleItems } from './filter.ts';
import type { TodoCard } from './types.ts';

const card = (id: number, text: string, state: TodoCard['state'] = 'pending'): TodoCard => ({
  id, text, state, segment: state === 'done' ? 'done' : state === 'suspended' ? 'paused' : 'active',
  plan_date: null, completed_label: null, category_id: null, category_name: null,
  assigned_agent: null, has_dispatch: false, created_by: null, updated_by: null,
});

test('empty query keeps everything', () => {
  assert.equal(matchesSearch('任何文字', ''), true);
  assert.equal(matchesSearch('任何文字', '   '), true);
});

test('substring match is case-insensitive', () => {
  assert.equal(matchesSearch('给 Claude 指派生成报告', 'claude'), true);
  assert.equal(matchesSearch('修复登录页闪烁', '登录'), true);
  assert.equal(matchesSearch('修复登录页闪烁', '不存在'), false);
});

test('visibleItems filters by search, keeping order', () => {
  const items = [card(1, '修复登录', 'pending'), card(2, '补 README', 'done'), card(3, '修复注册', 'done')];
  assert.deepEqual(visibleItems(items, '修复').map((i) => i.id), [1, 3]);
  assert.deepEqual(visibleItems(items, '').map((i) => i.id), [1, 2, 3]);
});

test('matchesDateRange includes both endpoints and hides tasks without a plan date', () => {
  const range = { from: '2026-01-10', to: '2026-01-20' };
  assert.equal(matchesDateRange('2026-01-10', range), true);
  assert.equal(matchesDateRange('2026-01-20', range), true);
  assert.equal(matchesDateRange('2026-01-15', range), true);
  assert.equal(matchesDateRange('2026-01-09', range), false);
  assert.equal(matchesDateRange('2026-01-21', range), false);
  assert.equal(matchesDateRange(null, range), false);
  assert.equal(matchesDateRange(null, { from: null, to: null }), true);
});

test('matchesDateRange treats a missing end as open-ended', () => {
  assert.equal(matchesDateRange('2027-01-01', { from: '2026-12-01', to: null }), true);
  assert.equal(matchesDateRange('2026-11-30', { from: '2026-12-01', to: null }), false);
  assert.equal(matchesDateRange('2026-01-01', { from: null, to: '2026-03-01' }), true);
  assert.equal(matchesDateRange('2026-04-01', { from: null, to: '2026-03-01' }), false);
  assert.equal(matchesDateRange(null, { from: '2026-12-01', to: null }), false);
});

test('visibleItems intersects search and plan date range, keeping order', () => {
  const a = { ...card(1, '修复登录'), plan_date: '2026-01-05' };
  const b = { ...card(2, '补 README'), plan_date: '2026-01-15' };
  const c = { ...card(3, '修复注册'), plan_date: null };
  const items = [a, b, c];
  assert.deepEqual(
    visibleItems(items, '修复', { from: '2026-01-01', to: '2026-01-10' }).map((i) => i.id),
    [1],
  );
  assert.deepEqual(
    visibleItems(items, '修复', { from: null, to: null }).map((i) => i.id),
    [1, 3],
  );
});
