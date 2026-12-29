import type { DiffBody, DiffLine, DiffMode } from '../types.ts';
import { t } from '../i18n.ts';
import { pairHunkLines } from '../diff.ts';
import { useHScroll } from '../hscroll.ts';

/** 单栏:两列行号(48+48) + 标记(20) + line-text 左右内边距(14)。 */
const INLINE_FIXED = 48 + 48 + 20 + 14;
/** 并排:每栏行号(46) + 标记(18) + line-text 左右内边距(14)。 */
const SPLIT_FIXED = 46 + 18 + 14;
const HUNK_HEADER_PADDING = 24;

/** 当前模式下最长一行需要横向滚动的像素数;行文本用真实的 `.line-text-inner` 宽度量。 */
function diffOverflow(root: HTMLElement, mode: DiffMode): number {
  const width = root.clientWidth;
  let maxLine = 0;
  root.querySelectorAll<HTMLElement>('.line-text-inner').forEach((el) => {
    maxLine = Math.max(maxLine, el.scrollWidth, el.offsetWidth);
  });
  let maxHeader = 0;
  root.querySelectorAll<HTMLElement>('.hunk-header-inner').forEach((el) => {
    maxHeader = Math.max(maxHeader, el.scrollWidth, el.offsetWidth);
  });
  let overflow = 0;
  if (maxLine > 0) {
    const needed = maxLine + (mode === 'inline' ? INLINE_FIXED : SPLIT_FIXED);
    const viewport = mode === 'inline' ? width : Math.floor(width / 2);
    overflow = Math.max(overflow, needed - viewport);
  }
  if (maxHeader > 0) {
    overflow = Math.max(overflow, maxHeader + HUNK_HEADER_PADDING - width);
  }
  return overflow;
}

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
        <span class="line-text-inner">
          {line.text}
          {line.truncated ? <span class="truncated-mark">…</span> : null}
        </span>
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
        <span class="line-text-inner">
          {line.text}
          {line.truncated ? <span class="truncated-mark">…</span> : null}
        </span>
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
  const hs = useHScroll((root) => diffOverflow(root, mode), [body, mode]);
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
    <div class={`diff-body is-${mode}`} ref={hs.rootRef} onWheel={hs.onWheel}>
      {body.hunks.map((hunk, hunkIndex) => (
        <div class="hunk" key={hunkIndex}>
          {hunk.header ? (
            <div class="hunk-header">
              <span class="hunk-header-inner">{hunk.header}</span>
            </div>
          ) : null}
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
      <div class="hscroll-bar" ref={hs.barRef} onScroll={hs.onScroll} aria-hidden="true">
        <div class="hscroll-inner" ref={hs.innerRef} />
      </div>
    </div>
  );
}
