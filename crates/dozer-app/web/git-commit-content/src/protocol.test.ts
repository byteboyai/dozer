import test from 'node:test';
import assert from 'node:assert/strict';
import { applyEnvelope, DEFAULT_LOCALE, type PushState } from './protocol.ts';
import type { Payload } from './types.ts';

const payload = (title: string): Payload => ({
  mode: 'split',
  selected_file: null,
  view: {
    kind: 'ready',
    detail: {
      id: 'a'.repeat(40),
      short_id: 'aaaaaaa',
      title,
      body: '',
      author_name: 'A',
      author_email: 'a@example.com',
      time_unix: 1,
      parents: [],
      refs: { branches: [], tags: [], truncated: false },
      additions: 1,
      deletions: 0,
      total_files: 0,
      files: [],
      tasks: [],
    },
  },
  full_file: null,
});

const env = (revision: number, title: string) =>
  JSON.stringify({
    protocol_version: 1,
    revision,
    ui_locale: 'en',
    locale_revision: 0,
    payload: payload(title),
  });

const state = (over: Partial<PushState> = {}): PushState => ({
  revision: 0,
  payload: null,
  locale: DEFAULT_LOCALE,
  localeRevision: 0,
  ...over,
});

test('applies a newer revision and drops an older one', () => {
  const s1 = applyEnvelope(state(), env(5, 'new'));
  assert.equal(s1.revision, 5);
  const s2 = applyEnvelope(s1, env(3, 'old'));
  assert.equal(s2.revision, 5);
  assert.equal((s2.payload!.view as { detail: { title: string } }).detail.title, 'new');
});

test('ignores malformed json and missing payload', () => {
  const s1 = applyEnvelope(state({ revision: 2 }), 'not json');
  assert.equal(s1.revision, 2);
  const s2 = applyEnvelope(s1, JSON.stringify({ revision: 9 }));
  assert.equal(s2.revision, 2);
});

test('carries locale context into state', () => {
  const s = applyEnvelope(
    state(),
    JSON.stringify({
      protocol_version: 1,
      revision: 1,
      ui_locale: 'zh-CN',
      locale_revision: 3,
      payload: payload('x'),
    }),
  );
  assert.equal(s.locale, 'zh-CN');
  assert.equal(s.localeRevision, 3);
});

test('keeps previous locale when absent', () => {
  const s = applyEnvelope(
    state({ locale: 'zh-CN', localeRevision: 4 }),
    JSON.stringify({ protocol_version: 1, revision: 1, payload: payload('x') }),
  );
  assert.equal(s.locale, 'zh-CN');
  assert.equal(s.localeRevision, 4);
});
