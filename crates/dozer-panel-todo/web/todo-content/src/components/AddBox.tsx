import { useEffect, useRef } from 'preact/hooks';
import { ChevronDown } from './ChevronDown.tsx';
import { isAddSubmit } from '../compose.ts';
import { MAX_TEXT_CHARS } from '../limits.ts';
import { t } from '../i18n.ts';
import { displayPlanDate } from '../calendar.ts';

const MIN_H = 44;
const MAX_H = 360;

interface Props {
  draft: string;
  height: number;
  onDraft(v: string): void;
  onSubmit(): void;
  onHeight(px: number, commit: boolean): void;
  collapsed: boolean;
  onCollapsed(v: boolean): void;
  categoryName: string;
  date: string | null;
  todayYear: number;
  onOpenCategory(anchor: DOMRect): void;
  onOpenDate(anchor: DOMRect): void;
  onClearDate(): void;
}

const rectOf = (e: Event) => (e.currentTarget as HTMLElement).getBoundingClientRect();

export function AddBox(p: Props) {
  const startRef = useRef<{ y: number; h: number } | null>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  // 只在用户点窄栏展开时聚焦输入框;首次渲染、切项目不抢焦点。
  const focusRef = useRef(false);
  useEffect(() => {
    if (!p.collapsed && focusRef.current) {
      focusRef.current = false;
      inputRef.current?.focus();
    }
  }, [p.collapsed]);
  const clamp = (h: number) => Math.max(MIN_H, Math.min(MAX_H, h));

  const onHandleDown = (e: PointerEvent) => {
    e.preventDefault();
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    startRef.current = { y: e.clientY, h: p.height };
  };
  const onHandleMove = (e: PointerEvent) => {
    const s = startRef.current;
    if (!s) return;
    // 向上拉增高(同原生:框顶的拖拽手柄向上拉)
    p.onHeight(clamp(s.h + (s.y - e.clientY)), false);
  };
  const onHandleUp = (e: PointerEvent) => {
    const s = startRef.current;
    startRef.current = null;
    if (s) p.onHeight(clamp(s.h + (s.y - e.clientY)), true);
  };

  if (p.collapsed) {
    return (
      <button
        type="button"
        class="add-bar"
        onClick={() => {
          focusRef.current = true;
          p.onCollapsed(false);
        }}
      >
        <span>＋ {t('add.placeholder', 'Add a new task')}</span>
        {p.draft.trim() !== '' ? <span class="add-bar-draft">{t('add.draft', 'Unsent draft')}</span> : null}
        <span class="spacer" />
        <ChevronDown up />
      </button>
    );
  }

  return (
    <div class="add-box">
      <div class="add-head">
        <div
          class="add-resize-handle"
          onPointerDown={onHandleDown}
          onPointerMove={onHandleMove}
          onPointerUp={onHandleUp}
        />
        <button type="button" class="icon-btn add-collapse" aria-label={t('add.collapse', 'Collapse')} title={t('add.collapse', 'Collapse')} onClick={() => p.onCollapsed(true)}>
          <ChevronDown />
        </button>
      </div>
      <div class="add-field">
        <textarea
          ref={inputRef}
          class="add-input"
          style={{ height: `${p.height}px` }}
          placeholder={t('add.placeholder', 'Add a new task')}
          maxLength={MAX_TEXT_CHARS}
          value={p.draft}
          onInput={(e) => p.onDraft((e.currentTarget as HTMLTextAreaElement).value)}
          onKeyDown={(e) => {
            if (isAddSubmit(e)) {
              e.preventDefault();
              p.onSubmit();
            }
          }}
        />
        <div class="add-options">
          <span class="spacer" />
          <button type="button" class="chip add-category" onClick={(e) => p.onOpenCategory(rectOf(e))}>
            <span class="add-category-name">{p.categoryName}</span>
            <ChevronDown />
          </button>
          <button type="button" class="date-badge" title={t('add.plan_date', 'Plan date')} onClick={(e) => p.onOpenDate(rectOf(e))}>
            <span aria-hidden="true">▦</span>
            <span>{displayPlanDate(p.date, p.todayYear)}</span>
          </button>
          {p.date ? (
            <button type="button" class="icon-btn" aria-label={t('add.clear_date', 'Clear date')} onClick={() => p.onClearDate()}>
              ×
            </button>
          ) : null}
          <button type="button" class="add-submit" aria-label={t('add.submit', 'Add')} onClick={() => p.onSubmit()}>
            ↑
          </button>
        </div>
      </div>
    </div>
  );
}
