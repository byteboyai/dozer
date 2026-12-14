import test from 'node:test';
import assert from 'node:assert/strict';
import { attribution } from './attribution.ts';

test('a person writing shows nothing', () => {
  assert.equal(attribution('user', 'user'), null);
  assert.equal(attribution(null, null), null);
});
test('an agent edit wins over who created it', () => {
  assert.deepEqual(attribution('user', 'claude'), { kind: 'edited', actor: 'claude' });
  assert.deepEqual(attribution('claude', 'codex'), { kind: 'edited', actor: 'codex' });
});
test('an agent creation stays visible after a person edits it', () => {
  assert.deepEqual(attribution('claude', 'user'), { kind: 'created', actor: 'claude' });
  assert.deepEqual(attribution('external', 'external'), { kind: 'created', actor: 'external' });
});
