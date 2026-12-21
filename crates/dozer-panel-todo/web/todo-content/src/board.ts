import type { TodoCard, TodoState, SetStatusTarget } from './types.ts';

/** 看板的列顺序(一个状态一列)。 */
export const BOARD_STATES: TodoState[] = ['suspended', 'pending', 'in_progress', 'done'];

export type BoardColumns = Record<TodoState, TodoCard[]>;

/** 按状态分列,列内保持原顺序。 */
export function boardColumns(items: TodoCard[]): BoardColumns {
  const cols: BoardColumns = { pending: [], in_progress: [], suspended: [], done: [] };
  for (const it of items) cols[it.state].push(it);
  return cols;
}

/** 「进行中」由 agent 执行时自动进入(同状态菜单、`set_status` 协议),不能手动拖入。 */
export function canDropInto(target: TodoState): target is SetStatusTarget {
  return target !== 'in_progress';
}

/** 放下后应发的目标状态;放回原列或目标不允许时为 null。 */
export function dropTarget(from: TodoState, to: TodoState | null): SetStatusTarget | null {
  if (to === null || to === from || !canDropInto(to)) return null;
  return to;
}
