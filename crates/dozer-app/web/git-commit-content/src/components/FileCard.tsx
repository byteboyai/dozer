import type { DiffMode, FileCard as FileCardData } from '../types.ts';
import { statusLabel, t } from '../i18n.ts';
import { DiffView } from './DiffView.tsx';

/** 与文件树右键「历史」项同一个图标(lucide file-clock)。 */
function FileClockIcon() {
  return (
    <svg class="btn-icon" viewBox="0 0 24 24" aria-hidden="true">
      <path d="M16 22h2a2 2 0 0 0 2-2V7l-5-5H6a2 2 0 0 0-2 2v3" />
      <path d="M14 2v4a2 2 0 0 0 2 2h4" />
      <circle cx="8" cy="16" r="6" />
      <path d="M9.5 17.5 8 16.25V14" />
    </svg>
  );
}

export function FileCard({
  file,
  index,
  mode,
  selected,
  expanding,
  onSelect,
  onExpand,
  onOpenFile,
}: {
  file: FileCardData;
  index: number;
  mode: DiffMode;
  selected: boolean;
  expanding: boolean;
  onSelect: () => void;
  onExpand: () => void;
  onOpenFile: () => void;
}) {
  return (
    <section
      id={`file-card-${index}`}
      class={`file-card${selected ? ' is-selected' : ''}`}
      onClick={onSelect}
    >
      <header class="file-card-head">
        <span class={`status-badge status-${file.status}`}>
          {statusLabel(file.status)}
        </span>
        <span class="file-path">
          {file.old_path ? (
            <>
              <span class="old-path">{file.old_path}</span>
              <span class="path-arrow" aria-hidden="true">
                {' → '}
              </span>
            </>
          ) : null}
          <span class="new-path">{file.path}</span>
        </span>
        <span class="file-stats">
          <span class="additions">+{file.additions}</span>
          <span class="deletions">-{file.deletions}</span>
        </span>
        <button
          type="button"
          class="btn small"
          onClick={(e) => {
            e.stopPropagation();
            onSelect();
            onOpenFile();
          }}
        >
          <FileClockIcon />
          {t('detail.file_history', 'File history')}
        </button>
      </header>
      <DiffView
        body={file.body}
        mode={mode}
        expanding={expanding}
        expandable={file.expandable}
        expandError={file.expand_error}
        onExpand={onExpand}
      />
    </section>
  );
}
