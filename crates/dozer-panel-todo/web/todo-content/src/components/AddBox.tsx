import { CalendarIcon } from './CalendarIcon.tsx';
import { useEffect, useLayoutEffect, useRef } from 'preact/hooks';
import { fitHeight } from '../../../../../dozer-app/web/shared/autogrow.ts';
import { ChevronDown } from './ChevronDown.tsx';
import { isAddSubmit } from '../compose.ts';
import { MAX_TEXT_CHARS } from '../limits.ts';
import { t } from '../i18n.ts';
import { displayPlanDate } from '../calendar.ts';

interface Props {
  draft: string;
  /** 默认高度(px);内容超出后自动长高 */
  height: number;
  onDraft(v: string): void;
  onSubmit(): void;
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
  const inputRef = useRef<HTMLTextAreaElement>(null);
  // 只在用户点窄栏展开时聚焦输入框;首次渲染、切项目不抢焦点。
  const focusRef = useRef(false);
  useEffect(() => {
    if (!p.collapsed && focusRef.current) {
      focusRef.current = false;
      inputRef.current?.focus();
    }
  }, [p.collapsed]);
  useLayoutEffect(() => {
    if (inputRef.current) fitHeight(inputRef.current, p.height);
  }, [p.draft, p.height, p.collapsed]);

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
            <CalendarIcon hasDate={!!p.date} />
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
