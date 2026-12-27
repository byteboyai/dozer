import test from 'node:test';
import assert from 'node:assert/strict';
import { h } from 'preact';
import render from 'preact-render-to-string';
import { LinkedTasks } from './components/LinkedTasks.ts';

test('renders nothing without linked tasks', () => {
  assert.equal(render(h(LinkedTasks, { todos: undefined })), '');
  assert.equal(render(h(LinkedTasks, { todos: [] })), '');
});

test('lists number, title and state, escaping the title', () => {
  const html = render(
    h(LinkedTasks, { todos: [{ todo_id: 7, title: '<img src=x>', state: 'review' }] }),
  );
  assert.match(html, /Related tasks/);
  assert.match(html, /#7/);
  assert.match(html, /&lt;img src=x>/);
  assert.match(html, /In review/);
  assert.doesNotMatch(html, /<img/);
});

test('is plain text when the host cannot open tasks', () => {
  const html = render(
    h(LinkedTasks, { todos: [{ todo_id: 7, title: 't', state: 'done' }], openable: false }),
  );
  assert.doesNotMatch(html, /<button/);
  assert.match(html, /#7/);
});

test('clicking a task asks the host to open it', () => {
  const sent: string[] = [];
  Object.assign(globalThis, { window: { ipc: { postMessage: (m: string) => sent.push(m) } } });
  const section = LinkedTasks({ todos: [{ todo_id: 7, title: 't', state: 'done' }] })!;
  const [, rows] = section.props.children as [unknown, { props: { onClick: () => void } }[]];
  rows[0].props.onClick();
  assert.deepEqual(sent.map((m) => JSON.parse(m)), [
    { protocol_version: 1, payload: { kind: 'open_todo', todo_id: 7 } },
  ]);
});
