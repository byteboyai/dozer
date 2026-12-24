import type { StatusFilter } from '../types.ts';
import { statusFilterLabel, STATUS_META } from '../statusMeta.ts';
import { isInlineCommit } from '../compose.ts';
import { t } from '../i18n.ts';
import { ChevronDown } from './ChevronDown.tsx';

interface Props {
  searchDraft: string;
  highlight: boolean;
  status: StatusFilter;
  /** 看板下状态由列表达,隐藏状态筛选 */
  showStatusFilter: boolean;
  searching: boolean;
  onDraft(v: string): void;
  onSubmit(explicit: boolean): void;
  onOpenStatusFilter(anchor: DOMRect): void;
}

export function Toolbar(p: Props) {
  const color = p.status === 'all' ? 'var(--cream)' : STATUS_META[p.status].color;
  return (
    <div class={`toolbar${p.highlight ? ' is-highlight' : ''}`}>
      {p.showStatusFilter ? (
      <button
        type="button"
        class="status-segment"
        style={{ color }}
        onClick={(e) => p.onOpenStatusFilter((e.currentTarget as HTMLElement).getBoundingClientRect())}
      >
        <span>{statusFilterLabel(p.status)}</span>
        <ChevronDown />
      </button>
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
