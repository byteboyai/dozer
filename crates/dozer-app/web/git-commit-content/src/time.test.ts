import test from 'node:test';
import assert from 'node:assert/strict';
import { relativeTimeParts } from './time.ts';

test('relative time buckets', () => {
  const now = 1_800_000_000;
  assert.deepEqual(relativeTimeParts(now - 10, now), { unit: 'just_now', count: 0 });
  assert.deepEqual(relativeTimeParts(now - 120, now), { unit: 'minutes', count: 2 });
  assert.deepEqual(relativeTimeParts(now - 3 * 3600, now), { unit: 'hours', count: 3 });
  assert.deepEqual(relativeTimeParts(now - 4 * 86400, now), { unit: 'days', count: 4 });
  assert.deepEqual(relativeTimeParts(now - 70 * 86400, now), { unit: 'months', count: 2 });
  assert.deepEqual(relativeTimeParts(now - 800 * 86400, now), { unit: 'years', count: 2 });
  assert.deepEqual(relativeTimeParts(now + 100, now), { unit: 'just_now', count: 0 });
});
