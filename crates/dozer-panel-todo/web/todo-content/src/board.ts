import type { TodoCard, TodoState, SetStatusTarget } from './types.ts';

/** 看板的列顺序(一个状态一列)。 */
export const BOARD_STATES: TodoState[] = ['suspended', 'pending', 'in_progress', 'blocked', 'review', 'done'];

export type BoardColumns = Record<TodoState, TodoCard[]>;

/** 按状态分列,列内保持原顺序。 */
export function boardColumns(items: TodoCard[]): BoardColumns {
  const cols: BoardColumns = { pending: [], in_progress: [], suspended: [], blocked: [], review: [], done: [] };
  for (const it of items) cols[it.state].push(it);
  return cols;
}

/** 放下后应发的目标状态;放回原列时为 null。 */
export function dropTarget(from: TodoState, to: TodoState | null): SetStatusTarget | null {
  if (to === null || to === from) return null;
  return to;
}
