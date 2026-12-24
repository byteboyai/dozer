export const pad2 = (n: number): string => String(n).padStart(2, '0');

export function daysInMonth(y: number, m: number): number {
  return new Date(y, m, 0).getDate();
}

/** 周日为 0(同原生 `first_weekday_of_month`)。 */
export function firstWeekday(y: number, m: number): number {
  return new Date(y, m - 1, 1).getDay();
}

/** 拍平的月历格:前导 null 补到该月 1 日的星期,末尾补满整周。 */
export function monthGrid(y: number, m: number): (number | null)[] {
  const cells: (number | null)[] = Array(firstWeekday(y, m)).fill(null);
  for (let d = 1; d <= daysInMonth(y, m); d++) cells.push(d);
  while (cells.length % 7 !== 0) cells.push(null);
  return cells;
}

export function shiftMonth(y: number, m: number, delta: number): { y: number; m: number } {
  const idx = y * 12 + (m - 1) + delta;
  return { y: Math.floor(idx / 12), m: (idx % 12) + 1 };
}

export function formatPlanDate(y: number, m: number, d: number): string {
  return `${String(y).padStart(4, '0')}-${pad2(m)}-${pad2(d)}`;
}

export function parsePlanDate(s: string | null): { y: number; m: number; d: number } | null {
  if (!s) return null;
  const match = /^(\d{4})-(\d{1,2})-(\d{1,2})$/.exec(s);
  if (!match) return null;
  const y = Number(match[1]);
  const m = Number(match[2]);
  const d = Number(match[3]);
  if (m < 1 || m > 12 || d < 1 || d > daysInMonth(y, m)) return null;
  return { y, m, d };
}

/** 界面上显示的计划日期:今年只显示月日,其他年份显示完整 YYYY-MM-DD。 */
export function displayPlanDate(s: string | null, currentYear: number): string {
  if (!s) return '-';
  const parsed = parsePlanDate(s);
  if (!parsed) return s;
  if (parsed.y === currentYear) return `${pad2(parsed.m)}-${pad2(parsed.d)}`;
  return formatPlanDate(parsed.y, parsed.m, parsed.d);
}
