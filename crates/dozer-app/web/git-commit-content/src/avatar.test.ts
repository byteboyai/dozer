import test from 'node:test';
import assert from 'node:assert/strict';
import { avatarFor, hashString } from './avatar.ts';

test('hash is deterministic and stable', () => {
  assert.equal(hashString('alice@example.com'), hashString('alice@example.com'));
  assert.notEqual(hashString('alice@example.com'), hashString('bob@example.com'));
});

test('avatar is derived locally from the email and has initials', () => {
  const a = avatarFor('Alice Smith', 'alice@example.com');
  const b = avatarFor('Alice Smith', 'alice@example.com');
  assert.deepEqual(a, b);
  assert.match(a.background, /^hsl\(/);
  assert.equal(a.initials, 'AS');
  assert.equal(a.key, 'alice@example.com');
  assert.ok(a.hue >= 0 && a.hue < 360);
  assert.ok(!a.background.includes('http'));
});

test('avatar prefers email for color and falls back to name', () => {
  const withEmail = avatarFor('Alice', 'a@example.com');
  const otherName = avatarFor('Bob', 'a@example.com');
  assert.equal(withEmail.hue, otherName.hue, 'same email -> same local color');
  assert.equal(withEmail.initials, 'A');
  const fallback = avatarFor('', '');
  assert.equal(fallback.key, 'unknown');
  assert.equal(fallback.initials, 'UN');
});
