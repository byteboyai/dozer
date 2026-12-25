import type { TodoCard, TodoState, SetStatusTarget } from './types.ts';
import { blockedFirst } from './segments.ts';

/** 看板的列顺序。「受阻」不单独成列,归在「进行中」,排在列内最前面,靠浅红底色区分。 */
export const BOARD_STATES: TodoState[] = ['suspended', 'pending', 'in_progress', 'review', 'done'];

/** 某状态的卡片放在哪一列。 */
export const boardColumnOf = (state: TodoState): TodoState =>
  state === 'blocked' ? 'in_progress' : state;

export type BoardColumns = Record<TodoState, TodoCard[]>;

/** 按状态分列,列内保持原顺序;「进行中」列里受阻的排最前。 */
export function boardColumns(items: TodoCard[]): BoardColumns {
  const cols: BoardColumns = { pending: [], in_progress: [], suspended: [], blocked: [], review: [], done: [] };
  for (const it of items) cols[boardColumnOf(it.state)].push(it);
  cols.in_progress = blockedFirst(cols.in_progress);
  return cols;
}

/** 放下后应发的目标状态;放回原列时为 null。 */
export function dropTarget(from: TodoState, to: TodoState | null): SetStatusTarget | null {
  // 受阻的卡片在「进行中」列内拖动不算改状态,免得顺手把受阻清掉。
  if (to === null || to === boardColumnOf(from)) return null;
  return to;
}
