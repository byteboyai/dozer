import type { CommitTask } from '../types.ts';
import { t, taskStateLabel } from '../i18n.ts';
import { send } from '../ipc.ts';

function Rows({ commit, tasks }: { commit: string; tasks: CommitTask[] }) {
  return (
    <>
      {tasks.map((task) => (
        <button
          type="button"
          class="task-row"
          key={task.id}
          onClick={() =>
            send({ kind: 'open_task', commit, todo_id: task.id })
          }
        >
          <span class="task-id">#{task.id}</span>
          <span class="task-title">{task.title}</span>
          <span class="meta-note">{taskStateLabel(task.state)}</span>
        </button>
      ))}
    </>
  );
}

/** 提交所属的任务:确定的在前,只是时间对得上的单独分组。 */
export function RelatedTasks({
  commit,
  tasks,
}: {
  commit: string;
  tasks: CommitTask[];
}) {
  if (tasks.length === 0) return null;
  const possible = tasks.filter((task) => task.possible);
  return (
    <section class="related-tasks">
      <h2>{t('detail.tasks.title', 'Related tasks')}</h2>
      <Rows commit={commit} tasks={tasks.filter((task) => !task.possible)} />
      {possible.length > 0 ? (
        <>
          <h3>
            {t('detail.tasks.possible', 'Same time window, may be unrelated')}
          </h3>
          <Rows commit={commit} tasks={possible} />
        </>
      ) : null}
    </section>
  );
}
