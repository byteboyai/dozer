import type { DiffBody, DiffLine, DiffMode } from '../types.ts';
import { t } from '../i18n.ts';
import { pairHunkLines } from '../diff.ts';

function signOf(line: DiffLine): string {
  if (line.kind === 'added') return '+';
  if (line.kind === 'removed') return '-';
  return ' ';
}

function InlineLine({ line }: { line: DiffLine }) {
  const classes = ['diff-line', 'inline', `is-${line.kind}`];
  return (
    <div class={classes.join(' ')}>
      <span class="lineno old">{line.old_no ?? ''}</span>
      <span class="lineno new">{line.new_no ?? ''}</span>
      <span class="sign">{signOf(line)}</span>
      <span class="line-text">
        {line.text}
        {line.truncated ? <span class="truncated-mark">…</span> : null}
      </span>
    </div>
  );
}

function SplitHalf({
  line,
  side,
}: {
  line: DiffLine | null;
  side: 'left' | 'right';
}) {
  if (!line) {
    return <div class={`split-half ${side} is-empty`} aria-hidden="true" />;
  }
  const classes = ['split-half', side, `is-${line.kind}`];
  const number = side === 'left' ? line.old_no : line.new_no;
  return (
    <div class={classes.join(' ')}>
      <span class="lineno">{number ?? ''}</span>
      <span class="sign">{signOf(line)}</span>
      <span class="line-text">
        {line.text}
        {line.truncated ? <span class="truncated-mark">…</span> : null}
      </span>
    </div>
  );
}

export function DiffView({
  body,
  mode,
  expanding,
  expandable,
  expandError,
  onExpand,
}: {
  body: DiffBody;
  mode: DiffMode;
  expanding: boolean;
  expandable: boolean;
  expandError: string | null;
  onExpand: () => void;
}) {
  if (body.kind === 'binary') {
    return <div class="diff-note">{t('file.binary', 'Binary file — diff not shown')}</div>;
  }
  if (body.kind === 'too_large') {
    return (
      <div class="diff-note deferred">
        <span>{t('file.too_large', 'File too large — diff not shown')}</span>
        {expanding ? (
          <span>{t('file.expanding', 'Loading diff…')}</span>
        ) : null}
        {expandError ? (
          <span class="diff-error">
            {t('file.expand_error', 'Failed to expand: {message}', {
              message: expandError,
            })}
          </span>
        ) : null}
        {!expanding && expandable ? (
          <button type="button" class="btn small" onClick={onExpand}>
            {t('file.expand', 'Expand')}
          </button>
        ) : null}
      </div>
    );
  }
  if (body.kind === 'deferred') {
    return (
      <div class="diff-note deferred">
        {expanding ? (
          <span>{t('file.expanding', 'Loading diff…')}</span>
        ) : (
          <span>{t('file.deferred', "This file's diff is too large to show by default")}</span>
        )}
        {!expanding && !expandable ? (
          <span class="diff-extra">
            {t('file.still_too_large', "This file's diff still exceeds the display limit")}
          </span>
        ) : null}
        {expandError ? (
          <span class="diff-error">
            {t('file.expand_error', 'Failed to expand: {message}', {
              message: expandError,
            })}
          </span>
        ) : null}
        {!expanding && expandable ? (
          <button type="button" class="btn small" onClick={onExpand}>
            {t('file.expand', 'Expand')}
          </button>
        ) : null}
      </div>
    );
  }
  if (body.hunks.length === 0) {
    return <div class="diff-note">{t('file.no_content', 'No content changes')}</div>;
  }
  return (
    <div class={`diff-body is-${mode}`}>
      {body.hunks.map((hunk, hunkIndex) => (
        <div class="hunk" key={hunkIndex}>
          <div class="hunk-header">{hunk.header}</div>
          {mode === 'inline' ? (
            <div class="diff-lines inline">
              {hunk.lines.map((line, lineIndex) => (
                <InlineLine line={line} key={lineIndex} />
              ))}
            </div>
          ) : (
            <div class="diff-lines split">
              {pairHunkLines(hunk.lines).map((row, rowIndex) =>
                row.noNewline ? (
                  <div class="split-no-newline" key={rowIndex}>
                    {row.text}
                  </div>
                ) : (
                  <div class="split-row" key={rowIndex}>
                    <SplitHalf line={row.left?.line ?? null} side="left" />
                    <SplitHalf line={row.right?.line ?? null} side="right" />
                  </div>
                ),
              )}
            </div>
          )}
        </div>
      ))}
    </div>
  );
}
