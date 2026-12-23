import test from 'node:test';
import assert from 'node:assert/strict';
import { loadCollapsed, saveCollapsed } from './addCollapsed.ts';

test('collapsed state defaults to expanded and survives a reload', () => {
  const m = new Map<string, string>();
  const store = { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) };
  assert.equal(loadCollapsed(store), false);
  saveCollapsed(true, store);
  assert.equal(loadCollapsed(store), true);
  saveCollapsed(false, store);
  assert.equal(loadCollapsed(store), false);
});

test('an unavailable store never throws', () => {
  const broken = {
    getItem: () => { throw new Error('nope'); },
    setItem: () => { throw new Error('nope'); },
  };
  assert.equal(loadCollapsed(broken), false);
  saveCollapsed(true, broken);
});
