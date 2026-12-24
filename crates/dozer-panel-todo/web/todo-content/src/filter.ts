import type { TodoCard } from './types.ts';

/** 计划日期范围(含起止两端,YYYY-MM-DD;只填一端时另一端不限)。 */
export interface DateRange {
  from: string | null;
  to: string | null;
}

export const EMPTY_DATE_RANGE: DateRange = { from: null, to: null };

export function hasDateRange(range: DateRange): boolean {
  return range.from !== null || range.to !== null;
}

/** 大小写不敏感的子串匹配;空/全空白查询匹配一切(同 Rust `filter_todos`)。 */
export function matchesSearch(text: string, query: string): boolean {
  const q = query.trim().toLowerCase();
  return q === '' || text.toLowerCase().includes(q);
}

/** 设了日期范围后,起止当天都算在内;没有计划日期的任务不显示。 */
export function matchesDateRange(planDate: string | null, range: DateRange): boolean {
  if (!hasDateRange(range)) return true;
  if (!planDate) return false;
  if (range.from !== null && planDate < range.from) return false;
  if (range.to !== null && planDate > range.to) return false;
  return true;
}

/** 关键词 + 计划日期范围过滤,保持原顺序。分类/来源/状态过滤已由 Rust 在推送前完成。 */
export function visibleItems(
  items: TodoCard[],
  search: string,
  range: DateRange = EMPTY_DATE_RANGE,
): TodoCard[] {
  return items.filter(
    (it) => matchesSearch(it.text, search) && matchesDateRange(it.plan_date, range),
  );
}
