import type { StatusFilter } from '../types.ts';
import { statusFilterLabel, STATUS_META } from '../statusMeta.ts';
import { isInlineCommit } from '../compose.ts';
import { t } from '../i18n.ts';
import { ChevronDown } from './ChevronDown.tsx';

interface Props {
  searchDraft: string;
  highlight: boolean;
  status: StatusFilter;
  view: 'list' | 'board';
  onToggleView(): void;
  onDraft(v: string): void;
  onSubmit(): void;
  onOpenStatusFilter(anchor: DOMRect): void;
}

export function Toolbar(p: Props) {
  const color = p.status === 'all' ? 'var(--cream)' : STATUS_META[p.status].color;
  return (
    <div class={`toolbar${p.highlight ? ' is-highlight' : ''}`}>
      {p.view === 'list' ? (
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
            p.onSubmit();
          }
        }}
        onBlur={() => p.onSubmit()}
      />
      <button type="button" class="icon-btn" aria-label={t('toolbar.search', 'Search')} onClick={() => p.onSubmit()}>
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
      </button>
      <button
        type="button"
        class="icon-btn"
        title={p.view === 'list' ? t('toolbar.view_board', 'Board') : t('toolbar.view_list', 'List')}
        aria-label={p.view === 'list' ? t('toolbar.view_board', 'Board') : t('toolbar.view_list', 'List')}
        onClick={() => p.onToggleView()}
      >
        <svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor"
          stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
          {p.view === 'list' ? (
            <>
              <path d="M6 5v11" /><path d="M12 5v6" /><path d="M18 5v14" />
            </>
          ) : (
            <>
              <path d="M3 5h.01" /><path d="M3 12h.01" /><path d="M3 19h.01" />
              <path d="M8 5h13" /><path d="M8 12h13" /><path d="M8 19h13" />
            </>
          )}
        </svg>
      </button>
    </div>
  );
}
