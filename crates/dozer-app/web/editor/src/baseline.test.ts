import test from 'node:test';
import assert from 'node:assert/strict';
import { Baseline } from './baseline.ts';

test('a failed save keeps the disk content as the baseline', () => {
  const b = new Baseline();
  b.reset('a');
  b.saveRequested('ab');
  b.saveFinished(false);
  assert.equal(b.isDirty('ab'), true);
  assert.equal(b.isDirty('a'), false);
});

test('a successful save moves the baseline', () => {
  const b = new Baseline();
  b.reset('a');
  b.saveRequested('ab');
  assert.equal(b.isDirty('a'), true, 'in flight is dirty');
  b.saveFinished(true);
  assert.equal(b.isDirty('ab'), false);
  assert.equal(b.isDirty('a'), true);
});
