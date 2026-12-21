import type { TodoCard } from './types.ts';

export interface Segments {
  active: TodoCard[];
  paused: TodoCard[];
  done: TodoCard[];
}

export function splitSegments(items: TodoCard[]): Segments {
  const s: Segments = { active: [], paused: [], done: [] };
  for (const it of items) s[it.segment].push(it);
  return s;
}

/** 卡片上的 `#NNN` 是任务的真实 id(与「发送给 Agent」带的 id、MCP 里的 id 一致),
 *  不随搜索、筛选或排序变化。 */
export function formatNumber(n: number): string {
  return `#${String(n).padStart(3, '0')}`;
}
