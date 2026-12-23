import test from 'node:test';
import assert from 'node:assert/strict';
import { NewTaskTracker, type KeyValueStore } from './newTasks.ts';
import type { ViewPayload, TodoCard } from './types.ts';

function card(id: number): TodoCard {
  return {
    id,
    text: `t${id}`,
    state: 'pending',
    segment: 'active',
    plan_date: null,
    completed_label: null,
    category_id: null,
    category_name: null,
    assigned_agent: null,
    has_dispatch: false,
    created_by: null,
    updated_by: null,
  };
}

function payload(project: number, ids: number[], categoryKey = 'all'): ViewPayload {
  return {
    project_id: project,
    category_key: categoryKey,
    items: ids.map(card),
    categories: [],
    add_height_px: 72,
    today: { year: 2026, month: 12, day: 23 },
    selected_id: null,
    scroll_nonce: 0,
    view: 'list',
  };
}

class MemoryStore implements KeyValueStore {
  m = new Map<string, string>();
  getItem(k: string) {
    return this.m.get(k) ?? null;
  }
  setItem(k: string, v: string) {
    this.m.set(k, v);
  }
}

test('first load only records a baseline and never animates', () => {
  const store = new MemoryStore();
  const tracker = new NewTaskTracker(store);
  assert.deepEqual(tracker.onPayload(payload(1, [1, 2])), []);
  assert.deepEqual(tracker.onPayload(payload(1, [1, 2, 3])), [3]);
});

test('same task animates at most once after commit; repeated pushes stay quiet', () => {
  const tracker = new NewTaskTracker(new MemoryStore());
  tracker.onPayload(payload(1, [1]));
  assert.deepEqual(tracker.onPayload(payload(1, [1, 2])), [2]);
  assert.deepEqual(tracker.onPayload(payload(1, [1, 2])), [2], 'uncommitted stays pending');
  tracker.commitPlayed(1, [2]);
  assert.deepEqual(tracker.onPayload(payload(1, [1, 2])), []);
});

test('changing category or source filter does not animate its items', () => {
  const tracker = new NewTaskTracker(new MemoryStore());
  tracker.onPayload(payload(1, [1], 'all'));
  assert.deepEqual(tracker.onPayload(payload(1, [1, 2], 'node:5')), []);
  // Now baseline absorbed 2; switching back adds nothing new.
  assert.deepEqual(tracker.onPayload(payload(1, [1, 2], 'all')), []);
  assert.deepEqual(tracker.onPayload(payload(1, [1, 2, 3], 'all')), [3]);
});

test('new tasks added while hidden replay on the next load and then commit', () => {
  const store = new MemoryStore();
  const first = new NewTaskTracker(store);
  first.onPayload(payload(1, [1, 2]));
  // Page destroyed while hidden; another task arrives before next open.
  const reopened = new NewTaskTracker(store);
  assert.deepEqual(reopened.onPayload(payload(1, [1, 2, 3])), [3]);
  reopened.commitPlayed(1, [3]);
  const again = new NewTaskTracker(store);
  assert.deepEqual(again.onPayload(payload(1, [1, 2, 3])), []);
});

test('uncommitted new ids survive a reload so the effect is not lost', () => {
  const store = new MemoryStore();
  const first = new NewTaskTracker(store);
  first.onPayload(payload(1, [1]));
  assert.deepEqual(first.onPayload(payload(1, [1, 2])), [2]);
  // Hidden page destroyed before the animation started/committed.
  const reopened = new NewTaskTracker(store);
  assert.deepEqual(reopened.onPayload(payload(1, [1, 2])), [2]);
});

test('switching projects only animates that projects genuinely new tasks', () => {
  const store = new MemoryStore();
  const tracker = new NewTaskTracker(store);
  tracker.onPayload(payload(1, [1, 2]));
  assert.deepEqual(tracker.onPayload(payload(2, [10, 11])), [], 'unseen project baselines');
  assert.deepEqual(tracker.onPayload(payload(1, [1, 2])), []);
  assert.deepEqual(tracker.onPayload(payload(1, [1, 2, 3])), [3]);
});

test('non-positive optimistic ids are ignored', () => {
  const tracker = new NewTaskTracker(new MemoryStore());
  tracker.onPayload(payload(1, [1]));
  assert.deepEqual(tracker.onPayload(payload(1, [1, -1, 0])), []);
});
