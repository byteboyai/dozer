import { CalendarIcon } from './CalendarIcon.tsx';
import { isInlineCommit } from '../compose.ts';
import { t } from '../i18n.ts';
import { displayPlanDate } from '../calendar.ts';

interface Props {
  searchDraft: string;
  highlight: boolean;
  searching: boolean;
  /* 日期范围选择器只在列表视图显示(看板按状态分列)。 */
  showDateRange: boolean;
  dateFrom: string | null;
  dateTo: string | null;
  todayYear: number;
  onOpenDateRange(anchor: DOMRect): void;
  onClearDateRange(): void;
  onDraft(v: string): void;
  onSubmit(explicit: boolean): void;
}

export function Toolbar(p: Props) {
  const hasRange = p.dateFrom !== null || p.dateTo !== null;
  const rangeLabel =
    p.dateFrom === null && p.dateTo === null
      ? t('date_range.placeholder', 'Plan date')
      : `${p.dateFrom ? displayPlanDate(p.dateFrom, p.todayYear) : '…'} – ${p.dateTo ? displayPlanDate(p.dateTo, p.todayYear) : '…'}`;
  return (
    <div class={`toolbar${p.highlight ? ' is-highlight' : ''}`}>
      {p.showDateRange ? (
        <>
          <button
            type="button"
            class={`date-range-btn${hasRange ? ' is-active' : ''}`}
            title={t('date_range.placeholder', 'Plan date')}
            aria-label={t('date_range.placeholder', 'Plan date')}
            onClick={(e) =>
              p.onOpenDateRange((e.currentTarget as HTMLElement).getBoundingClientRect())
            }
          >
            <CalendarIcon hasDate={hasRange} />
            <span class="date-range-label">{rangeLabel}</span>
          </button>
          {hasRange ? (
            <button
              type="button"
              class="icon-btn date-range-clear"
              aria-label={t('date_range.clear', 'Clear date range')}
              title={t('date_range.clear', 'Clear date range')}
              onClick={() => p.onClearDateRange()}
            >
              ×
            </button>
          ) : null}
        </>
      ) : null}
      <input
        class="search-input"
        type="text"
        placeholder={t('toolbar.search_placeholder', 'Search tasks...')}
        value={p.searchDraft}
        onInput={(e) => p.onDraft((e.currentTarget as HTMLInputElement).value)}
        onKeyDown={(e) => {
          if (isInlineCommit(e)) {
            e.preventDefault();
            p.onSubmit(true);
          }
        }}
        onBlur={() => p.onSubmit(false)}
      />
      <button type="button" class="icon-btn" aria-label={t('toolbar.search', 'Search')} aria-busy={p.searching} onClick={() => p.onSubmit(true)}>
        {p.searching ? <span class="search-spinner" aria-hidden="true" /> : (
        <svg
          aria-hidden="true"
          width="18"
          height="18"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          stroke-width="2"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <circle cx="11" cy="11" r="8" />
          <path d="m21 21-4.3-4.3" />
        </svg>
        )}
      </button>
    </div>
  );
}
