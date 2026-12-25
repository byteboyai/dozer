import type { TodoCard } from './types.ts';

export interface Segments {
  /** 未完成(含建议),保持推送顺序;受阻的排在最前面 */
  active: TodoCard[];
  done: TodoCard[];
}

/** 受阻的任务排在最前面,其余保持原顺序(稳定排序)。 */
export function blockedFirst(items: TodoCard[]): TodoCard[] {
  return [...items.filter((i) => i.state === 'blocked'), ...items.filter((i) => i.state !== 'blocked')];
}

export function splitSegments(items: TodoCard[]): Segments {
  const s: Segments = { active: [], done: [] };
  for (const it of items) s[it.segment === 'done' ? 'done' : 'active'].push(it);
  s.active = blockedFirst(s.active);
  return s;
}

/** 卡片上的 `#NNN` 是任务的真实 id(与「发送给 Agent」带的 id、MCP 里的 id 一致),
 *  不随搜索、筛选或排序变化。 */
export function formatNumber(n: number): string {
  return `#${String(n).padStart(3, '0')}`;
}

/** “已完成”分段一次显示的条数。 */
export const DONE_PAGE = 50;

/** 已完成的按完成时间倒序排(没有时间的旧数据在最后),只留前 `limit` 条;其余任务原样不动。 */
export function limitDone(items: TodoCard[], limit: number): { shown: TodoCard[]; doneTotal: number } {
  const rest = items.filter((i) => i.segment !== 'done');
  const done = items
    .filter((i) => i.segment === 'done')
    .sort((a, b) => (b.completed_at_ms ?? -1) - (a.completed_at_ms ?? -1));
  return { shown: [...rest, ...done.slice(0, limit)], doneTotal: done.length };
}
