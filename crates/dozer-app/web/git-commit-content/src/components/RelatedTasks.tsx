import type { CommitTask } from '../types.ts';
import { t, taskStateLabel } from '../i18n.ts';
import { send } from '../ipc.ts';

function Rows({ commit, tasks }: { commit: string; tasks: CommitTask[] }) {
  return (
    <>
      {tasks.map((task) => {
        const cells = (
          <>
            <span class="task-id">#{task.id}</span>
            <span class="task-title">{task.title}</span>
            <span class="meta-note">{taskStateLabel(task.state)}</span>
            {task.verdict === false ? (
              <span class="meta-note review-unrelated">
                {t('detail.tasks.verdict_unrelated', 'Review: unrelated')}
              </span>
            ) : null}
          </>
        );
        return task.static_row ? (
          <div class="task-row static" key={task.id}>{cells}</div>
        ) : (
          <button
            type="button"
            class="task-row"
            key={task.id}
            onClick={() => send({ kind: 'open_task', commit, todo_id: task.id })}
          >
            {cells}
          </button>
        );
      })}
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
  if (tasks.length === 0) {
    return (
      <div class="placeholder">
        {t('detail.tasks.empty', 'No related tasks')}
      </div>
    );
  }
  // 与任务详情一致:复核认为属于的(原本只是可能、或复核补充的)单列一组。
  const reviewed = tasks.filter(
    (task) => task.by_review_only || (task.possible && task.verdict === true),
  );
  const rest = tasks.filter((task) => !reviewed.includes(task));
  const possible = rest.filter((task) => task.possible);
  return (
    <section class="related-tasks">
      <Rows commit={commit} tasks={rest.filter((task) => !task.possible)} />
      {reviewed.length > 0 ? (
        <>
          <h3>{t('detail.tasks.reviewed', 'Agent review')}</h3>
          <Rows commit={commit} tasks={reviewed} />
        </>
      ) : null}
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
