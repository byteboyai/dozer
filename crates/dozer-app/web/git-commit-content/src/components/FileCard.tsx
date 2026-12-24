import type { DiffMode, FileCard as FileCardData } from '../types.ts';
import { statusLabel, t } from '../i18n.ts';
import { DiffView } from './DiffView.tsx';

export function FileCard({
  file,
  index,
  mode,
  selected,
  shortId,
  expanding,
  onSelect,
  onExpand,
  onOpenFile,
}: {
  file: FileCardData;
  index: number;
  mode: DiffMode;
  selected: boolean;
  shortId: string;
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
        {/* 删掉的文件在这个提交里没有内容可看。 */}
        {file.status === 'deleted' ? null : (
          <button
            type="button"
            class="btn small"
            onClick={(e) => {
              e.stopPropagation();
              onSelect();
              onOpenFile();
            }}
          >
            {t('detail.view_file', 'View file @{short}', { short: shortId })}
          </button>
        )}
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
