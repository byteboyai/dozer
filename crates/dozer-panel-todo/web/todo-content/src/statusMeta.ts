import type { TodoState } from './types.ts';
import { t } from './i18n.ts';

export const STATUS_META: Record<TodoState, { labelKey: string; color: string }> = {
  pending: { labelKey: 'status.pending', color: 'var(--cyan)' },
  in_progress: { labelKey: 'status.in_progress', color: 'var(--gold)' },
  suspended: { labelKey: 'status.suspended', color: 'var(--cream)' },
  blocked: { labelKey: 'status.blocked', color: 'var(--red)' },
  review: { labelKey: 'status.review', color: 'var(--green)' },
  done: { labelKey: 'status.done', color: 'var(--dim)' },
};

const STATUS_FALLBACK: Record<TodoState, string> = {
  pending: 'To do',
  in_progress: 'In progress',
  suspended: 'Suggested',
  blocked: 'Blocked',
  review: 'In review',
  done: 'Done',
};

/** 状态标签(随当前 locale 解析)。 */
export function statusLabel(s: TodoState): string {
  return t(STATUS_META[s].labelKey, STATUS_FALLBACK[s]);
}

/** 状态菜单与列表卡片状态下拉里「受阻」归入「进行中」(与 Rust `status_choice_state` 对齐)。 */
export function statusChoiceState(s: TodoState): TodoState {
  return s === 'blocked' ? 'in_progress' : s;
}

/** 状态菜单可选的状态(不含「受阻」;受阻归进行中)。 */
export const STATUS_CHOICES: readonly TodoState[] = [
  'pending',
  'suspended',
  'in_progress',
  'review',
  'done',
];
