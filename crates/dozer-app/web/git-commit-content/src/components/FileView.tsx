import type { FileView as FileViewData } from '../types.ts';
import { t } from '../i18n.ts';
import { splitFileLines } from '../diff.ts';
import { useHScroll } from '../hscroll.ts';

/** 行号列 52 + line-text 左右内边距 14。 */
const FILE_LINE_FIXED = 52 + 14;

function fileOverflow(root: HTMLElement): number {
  let maxLine = 0;
  root.querySelectorAll<HTMLElement>('.line-text-inner').forEach((el) => {
    maxLine = Math.max(maxLine, el.scrollWidth, el.offsetWidth);
  });
  if (maxLine === 0) return 0;
  return maxLine + FILE_LINE_FIXED - root.clientWidth;
}

export function FileView({
  view,
  path,
  shortId,
  onBack,
}: {
  view: FileViewData | null;
  path: string;
  shortId: string;
  onBack: () => void;
}) {
  const current = view && view.path === path ? view : null;
  const hs = useHScroll(fileOverflow, [current, path]);
  return (
    <div class="fileview">
      <header class="fileview-head">
        <button type="button" class="btn small" onClick={onBack}>
          {t('fileview.back', 'Back to commit')}
        </button>
        <h2 class="fileview-title">
          {t('fileview.title', '{path} @{short}', { path, short: shortId })}
        </h2>
      </header>
      {current === null || current.kind === 'loading' ? (
        <div class="diff-note">{t('fileview.loading', 'Loading file…')}</div>
      ) : null}
      {current?.kind === 'binary' ? (
        <div class="diff-note">
          {t('fileview.binary', 'Binary file cannot be shown as text')}
        </div>
      ) : null}
      {current?.kind === 'too_large' ? (
        <div class="diff-note">
          {t('fileview.too_large', 'File too large to show ({bytes} bytes)', {
            bytes: String(current.bytes),
          })}
        </div>
      ) : null}
      {current?.kind === 'not_utf8' ? (
        <div class="diff-note">
          {t('fileview.not_utf8', 'File is not valid UTF-8 text')}
        </div>
      ) : null}
      {current?.kind === 'not_a_file' ? (
        <div class="diff-note">
          {t('fileview.not_file', 'This path is not a regular file in this commit')}
        </div>
      ) : null}
      {current?.kind === 'missing' ? (
        <div class="diff-note">
          {t('fileview.missing', 'This file does not exist in this commit')}
        </div>
      ) : null}
      {current?.kind === 'error' ? (
        <div class="diff-note diff-error">{current.message}</div>
      ) : null}
      {current?.kind === 'text' ? (
        <div class="fileview-body" ref={hs.rootRef} onWheel={hs.onWheel}>
          {current.truncated ? (
            <div class="diff-note banner">
              {t('fileview.truncated', 'Showing the first {shown} of {total} lines', {
                shown: String(current.shown_lines),
                total: String(current.total_lines),
              })}
            </div>
          ) : null}
          {current.total_lines === 0 ? (
            <div class="diff-note">{t('fileview.empty', 'Empty file')}</div>
          ) : (
            <div class="file-lines">
              {splitFileLines(current.text).map((line, index) => (
                <div class="file-line" key={index}>
                  <span class="lineno">{index + 1}</span>
                  <span class="line-text">
                    <span class="line-text-inner">{line}</span>
                  </span>
                </div>
              ))}
              <div class="hscroll-bar" ref={hs.barRef} onScroll={hs.onScroll} aria-hidden="true">
                <div class="hscroll-inner" ref={hs.innerRef} />
              </div>
            </div>
          )}
        </div>
      ) : null}
    </div>
  );
}
