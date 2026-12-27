// 这次对话做过的任务,显示在会话总结下方;点一条由宿主打开任务详情。
// 用 `h` 而不是 JSX,`node --test` 才能直接加载。
import { h } from 'preact';
import type { LinkedTodo } from '../types.ts';
import { t } from '../i18n.ts';

const STATE_FALLBACK: Record<LinkedTodo['state'], string> = {
  pending: 'To do',
  suggested: 'Suggested',
  in_progress: 'In progress',
  blocked: 'Blocked',
  review: 'In review',
  done: 'Done',
};

function open(todoId: number) {
  window.ipc?.postMessage(
    JSON.stringify({ protocol_version: 1, payload: { kind: 'open_todo', todo_id: todoId } }),
  );
}

export function LinkedTasks({
  todos,
  openable = true,
}: {
  todos?: LinkedTodo[];
  openable?: boolean;
}) {
  if (!todos?.length) return null;
  return h(
    'section',
    { class: 'linked-tasks' },
    h('h2', { class: 'linked-title' }, t('trace.linked_todos', 'Related tasks')),
    todos.map((todo) =>
      h(
        openable ? 'button' : 'div',
        openable
          ? { type: 'button', class: 'linked-row', key: todo.todo_id, onClick: () => open(todo.todo_id) }
          : { class: 'linked-row static', key: todo.todo_id },
        h('span', { class: 'linked-id' }, `#${todo.todo_id}`),
        h('span', { class: 'linked-name' }, todo.title),
        h(
          'span',
          { class: 'linked-state' },
          t(`trace.todo_state_${todo.state}`, STATE_FALLBACK[todo.state]),
        ),
      ),
    ),
  );
}
