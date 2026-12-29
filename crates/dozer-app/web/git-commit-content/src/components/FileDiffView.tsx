import { useState } from 'preact/hooks';
import type { DiffBody, DiffMode } from '../types.ts';
import { t } from '../i18n.ts';
import { countChanges } from '../diff.ts';
import { DiffView } from './DiffView.tsx';

/** 内嵌模式显示整份文件的行数上限,超过退回只显示改动片段。 */
export const MAX_FULL_LINES = 10000;

/** 文件历史的单文件 diff:顶部摘要与内嵌/并排切换;内嵌显示完整文件,并排只显示改动片段。 */
export function FileDiffView({
  body,
  full,
  initialMode,
}: {
  body: DiffBody;
  full: DiffBody;
  initialMode: DiffMode;
}) {
  const [mode, setMode] = useState<DiffMode>(initialMode);
  const { additions, deletions } = countChanges(body);
  const fullLines =
    full.kind === 'hunks' ? full.hunks.reduce((n, h) => n + h.lines.length, 0) : 0;
  const tooLong = fullLines > MAX_FULL_LINES;
  const shown = mode === 'inline' && !tooLong && additions + deletions > 0 ? full : body;

  return (
    <section class="file-card file-diff-card">
      <header class="file-diff-head">
        <span class="file-stats">
          <span class="additions">+{additions}</span>
          <span class="deletions">-{deletions}</span>
        </span>
        {mode === 'inline' && tooLong ? (
          <span class="file-diff-note">
            {t('file.full_too_long', 'File too long, showing changed parts only')}
          </span>
        ) : null}
        <div class="mode-toggle" role="group">
          {(['inline', 'split'] as const).map((value) => (
            <button
              key={value}
              type="button"
              class={mode === value ? 'active' : ''}
              aria-pressed={mode === value}
              onClick={() => setMode(value)}
            >
              {value === 'inline' ? t('mode.inline', 'Inline') : t('mode.split', 'Side by side')}
            </button>
          ))}
        </div>
      </header>
      <DiffView
        body={shown}
        mode={mode}
        expanding={false}
        expandable={false}
        expandError={null}
        onExpand={() => {}}
      />
    </section>
  );
}
