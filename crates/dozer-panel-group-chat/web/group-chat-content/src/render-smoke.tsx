import test from 'node:test';
import assert from 'node:assert/strict';
import { render } from 'preact-render-to-string';
import { App } from './components/App.tsx';
import { Dialogs } from './components/Dialogs.tsx';
import { setLocale } from './i18n.ts';
import {
  unloadedFixture, noGroupsFixture,
  conversationFixture, runningFixture, failedFixture, maliciousFixture, hintFixture,
  noMembersFixture, noSelectionFixture,
} from './fixtures.ts';

setLocale('en');

test('unloaded shows loading, not the empty-state', () => {
  const out = render(<App payload={unloadedFixture} />);
  assert.match(out, /Loading/);
  assert.doesNotMatch(out, /No group chats yet/);
});

test('loaded with no groups shows the empty-state', () => {
  assert.match(render(<App payload={noGroupsFixture} />), /No group chats yet/);
});

test('member bar lists handles with agent icons and an add button', () => {
  const out = render(<App payload={conversationFixture} />);
  assert.match(out, /@architect/);
  assert.match(out, /class="gc-chip-icon"/);
  assert.match(out, /@reviewer/);
  // 消息头只留图标和群内名称,不再跟灰色的 agent 名。
  assert.doesNotMatch(out, /gc-agent/);
  assert.match(out, /Add member/);
});

test('messages render authors, markdown and durations', () => {
  const out = render(<App payload={conversationFixture} />);
  assert.match(out, />You</);
  assert.match(out, /<strong>Reasons<\/strong>/);
  assert.match(out, /<li>Blocks credential stuffing<\/li>/);
  assert.match(out, /<code>rate limiting<\/code>/);
  assert.match(out, /2\.3 s/);
});

test('messages have no push-to-todo controls', () => {
  const out = render(<App payload={conversationFixture} />);
  assert.doesNotMatch(out, /To to-do|Added to to-do/);
});

test('running and queued messages show status labels and a stop control', () => {
  const out = render(<App payload={runningFixture} />);
  assert.match(out, /Speaking/);
  assert.match(out, /Queued/);
  assert.match(out, /Stop this round/);
});

test('failed message shows reason and retry; cancelled shows retry too', () => {
  const out = render(<App payload={failedFixture} />);
  assert.match(out, /Speaking timed out/);
  assert.match(out, /Cancelled/);
  assert.equal((out.match(/Retry/g) ?? []).length, 2);
});

// Review Focus 5
test('hostile content is escaped in the rendered page', () => {
  const out = render(<App payload={maliciousFixture} />);
  assert.doesNotMatch(out, /<script/i);
  assert.doesNotMatch(out, /<img/i);
  assert.doesNotMatch(out, /href="javascript/i);
  assert.match(out, /&lt;script&gt;/);
});

test('hint is shown near the composer', () => {
  assert.match(render(<App payload={hintFixture} />), /Members not found: @nobody/);
});

test('empty group shows a hint to add members and disables nothing silently', () => {
  const out = render(<App payload={noMembersFixture} />);
  assert.match(out, /no members yet/);
});

test('no selected group but groups exist prompts to pick one', () => {
  assert.match(render(<App payload={noSelectionFixture} />), /Select a group chat/);
});

test('composer placeholder explains @ and keys', () => {
  const out = render(<App payload={conversationFixture} />);
  assert.match(out, /use @ to call on members/);
});

test('member bar has a take-turns checkbox after add member and switches the placeholder', () => {
  const off = render(<App payload={conversationFixture} />);
  assert.ok(off.indexOf('Add member') < off.indexOf('gc-turn-taking'), 'checkbox after add member');
  assert.match(off, /<label class="gc-turn-taking"><input type="checkbox"/);
  assert.match(off, /Take turns/);
  assert.doesNotMatch(off, /all members take turns/);

  const on = render(
    <App
      payload={{
        ...conversationFixture,
        groups: [{ ...conversationFixture.groups[0], turn_taking: true }],
      }}
    />,
  );
  assert.match(on, /class="gc-turn-taking"><input type="checkbox" checked/);
  assert.match(on, /all members take turns/);
});


test('composer uses the shared height and an arrow send button', () => {
  const out = render(<App payload={conversationFixture} />);
  assert.match(out, /class="gc-input"[^>]*style="height:72px;?"/);
  assert.match(out, /class="gc-send"/);
  assert.match(out, /aria-label="Send"/);
  assert.match(out, />↑<\/button>/);
});

test('member dialog form labels use their own class, not the composer field shell', () => {
  const group = conversationFixture.groups[0];
  const out = render(
    <Dialogs
      state={{ kind: 'member', groupId: group.id, editing: group.members[0] }}
      group={group}
      onClose={() => {}}
    />,
  );
  assert.match(out, /<label class="gc-form-field">/);
  assert.doesNotMatch(out, /class="gc-field"/);
});

test('members and their messages are coloured by the agent colour, not by join order', () => {
  const out = render(<App payload={conversationFixture} />);
  for (const [cls, color] of [['gc-chip', '#47DEF0'], ['gc-chip', '#4D8CFF'], ['gc-msg', '#47DEF0'], ['gc-msg', '#4D8CFF']]) {
    assert.match(out, new RegExp(`class="${cls}[^"]*" style="--accent:\\s*${color}`), `${cls} ${color}`);
  }
  assert.doesNotMatch(out, /gc-c[0-9]/);
});

test('composer has a collapse button', () => {
  const out = render(<App payload={conversationFixture} />);
  assert.match(out, /class="gc-collapse"[^>]*aria-label="Collapse"/);
});

test('a collapsed composer renders as a single bar and remembers it', () => {
  const store = new Map([['dozer.group_chat.composer.collapsed', '1']]);
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v) },
  });
  try {
    const out = render(<App payload={conversationFixture} />);
    assert.match(out, /class="gc-bar"/);
    assert.match(out, /Type a message/);
    assert.doesNotMatch(out, /class="gc-input"/);
  } finally {
    Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: undefined });
  }
});

const summaryOf = (over: Partial<NonNullable<typeof conversationFixture.summary>>) => ({
  ...conversationFixture,
  summary: { text: 'Agreed on **plan B**', uncovered: 0, generating: false, error: null, ...over },
});

test('no summary renders no summary area', () => {
  assert.doesNotMatch(render(<App payload={conversationFixture} />), /gc-summary/);
});

test('summary scrolls with the messages, before the first one', () => {
  const out = render(<App payload={summaryOf({})} />);
  assert.match(out, /gc-summary-title/);
  assert.match(out, /<strong>plan B<\/strong>/);
  const at = (needle: string) => out.indexOf(needle);
  assert.ok(at('class="gc-messages"') < at('class="gc-summary"'));
  assert.ok(at('class="gc-summary"') < at('class="gc-msg '));
});

test('summary text is escaped', () => {
  const out = render(<App payload={summaryOf({ text: '<img src=x onerror=alert(1)>' })} />);
  assert.doesNotMatch(out, /<img src=x/);
});

test('summary shows uncovered count and failure', () => {
  const out = render(<App payload={summaryOf({ uncovered: 3, error: 'timed out' })} />);
  assert.match(out, /3 new messages not summarized/);
  assert.match(out, /timed out/);
});

