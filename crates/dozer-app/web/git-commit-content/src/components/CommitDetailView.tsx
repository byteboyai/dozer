import { useEffect, useState } from 'preact/hooks';
import type { CommitDetail, DiffMode } from '../types.ts';
import { relativeTimeText, statusLabel, t } from '../i18n.ts';
import { avatarFor } from '../avatar.ts';
import { copyText } from '../clipboard.ts';
import { send } from '../ipc.ts';
import { FileCard } from './FileCard.tsx';

function RenamePath({
  oldPath,
  path,
}: {
  oldPath: string | null;
  path: string;
}) {
  if (!oldPath) return <span class="new-path">{path}</span>;
  return (
    <>
      <span class="old-path">{oldPath}</span>
      <span class="path-arrow" aria-hidden="true">
        {' → '}
      </span>
      <span class="new-path">{path}</span>
    </>
  );
}

export function CommitDetailView({
  detail,
  mode: modeProp,
  selectedFile,
  revision,
  nowSeconds,
  onOpenFile,
}: {
  detail: CommitDetail;
  mode: DiffMode;
  selectedFile: string | null;
  revision: number;
  nowSeconds: number;
  onOpenFile: (path: string) => void;
}) {
  const [selectedPath, setSelectedPath] = useState<string | null>(selectedFile);
  const [mode, setModeState] = useState<DiffMode>(modeProp);
  const [fileListOpen, setFileListOpen] = useState(false);
  const [expanding, setExpanding] = useState<Set<string>>(new Set());
  const [loadMoreBusy, setLoadMoreBusy] = useState(false);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    setSelectedPath(selectedFile);
  }, [selectedFile, detail.id]);

  useEffect(() => {
    setModeState(modeProp);
  }, [modeProp, detail.id]);

  useEffect(() => {
    setFileListOpen(false);
  }, [detail.id]);

  useEffect(() => {
    setExpanding((prev) => {
      if (prev.size === 0) return prev;
      const next = new Set(prev);
      let changed = false;
      for (const path of prev) {
        const file = detail.files.find((f) => f.path === path);
        if (
          !file ||
          (file.body.kind !== 'deferred' && file.body.kind !== 'too_large') ||
          !file.expandable ||
          file.expand_error !== null
        ) {
          next.delete(path);
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, [detail]);

  useEffect(() => {
    setLoadMoreBusy(false);
  }, [detail.id, detail.files.length, revision]);

  const selectFile = (path: string) => {
    setSelectedPath(path);
    send({ kind: 'select_file', commit: detail.id, path });
  };

  const expandFile = (path: string) => {
    setExpanding((prev) => new Set(prev).add(path));
    send({ kind: 'expand_file', commit: detail.id, path });
  };

  const loadMore = () => {
    setLoadMoreBusy(true);
    send({ kind: 'load_more', commit: detail.id });
  };

  const chooseMode = (next: DiffMode) => {
    setModeState(next);
    send({ kind: 'set_mode', mode: next });
  };

  const scrollToCard = (path: string, index: number) => {
    selectFile(path);
    setFileListOpen(false);
    if (typeof document === 'undefined') return;
    const el = document.getElementById(`file-card-${index}`);
    if (el && typeof el.scrollIntoView === 'function') {
      const reduce =
        typeof window !== 'undefined' &&
        typeof window.matchMedia === 'function' &&
        window.matchMedia('(prefers-reduced-motion: reduce)').matches;
      el.scrollIntoView({ block: 'start', behavior: reduce ? 'auto' : 'smooth' });
    }
  };

  const onCopy = async () => {
    const ok = await copyText(detail.id);
    if (!ok) return;
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };

  const avatar = avatarFor(detail.author_name, detail.author_email);
  const author = detail.author_name?.trim() || t('detail.no_author', 'Unknown author');
  const parentLabel =
    detail.parents.length === 0
      ? t('detail.parents_none', 'No parent commit')
      : detail.parents.length === 1
        ? t('detail.parents_one', '1 parent:')
        : t('detail.parents_many', '{count} parents:', {
            count: String(detail.parents.length),
          });

  return (
    <article class="commit-detail">
      <div class="author-row">
        <div
          class="avatar"
          style={{ background: avatar.background, color: avatar.foreground }}
          aria-hidden="true"
        >
          {avatar.initials}
        </div>
        <span class="author-name">{author}</span>
        <time
          class="commit-time"
          dateTime={new Date(detail.time_unix * 1000).toISOString()}
          title={new Date(detail.time_unix * 1000).toLocaleString()}
        >
          {relativeTimeText(detail.time_unix, nowSeconds)}
        </time>
      </div>

      <div class="commit-meta-row">
        <span class="commit-id">{detail.id}</span>
        <button type="button" class="btn small" onClick={onCopy}>
          {copied ? t('detail.copied', 'Copied') : t('detail.copy', 'Copy')}
        </button>
        <span class="parents">
          <span class="meta-label">{parentLabel}</span>
          {detail.parents.map((parent, index) => (
            <span class="parent-link-wrap" key={parent.id}>
              {index > 0 ? <span class="comma">, </span> : null}
              <button
                type="button"
                class="link-btn"
                onClick={() =>
                  send({ kind: 'open_commit', commit: detail.id, target: parent.id })
                }
              >
                {parent.short_id}
              </button>
            </span>
          ))}
        </span>
      </div>

      <div class="refs-row">
        {detail.refs.branches.map((name) => (
          <span class="ref-chip branch" key={`branch-${name}`}>
            {name}
          </span>
        ))}
        {detail.refs.tags.map((name) => (
          <span class="ref-chip tag" key={`tag-${name}`}>
            {name}
          </span>
        ))}
        {detail.refs.truncated ? (
          <span class="meta-note">
            {t('detail.refs_truncated', 'Too many refs; some were not checked')}
          </span>
        ) : null}
      </div>

      <h1 class="commit-title">{detail.title}</h1>
      {detail.body.trim() !== '' ? (
        <pre class="commit-message">{detail.body}</pre>
      ) : null}
      {detail.parents.length > 1 ? (
        <div class="merge-notice">
          {t(
            'detail.merge_notice',
            'Merge commit; diff shown against the first parent {parent}.',
            { parent: detail.parents[0].short_id },
          )}
        </div>
      ) : null}

      <div class="stats-row">
        <div class="stats-text">
          <span>{t('detail.stats_prefix', 'Showing ')}</span>
          <button
            type="button"
            class="link-btn stats-toggle"
            aria-expanded={fileListOpen}
            onClick={() => setFileListOpen((open) => !open)}
          >
            {t('detail.files_count', '{count} changed files', {
              count: String(detail.total_files),
            })}
          </button>
          <span>
            {t(
              'detail.stats_suffix',
              ' with {additions} additions and {deletions} deletions',
              {
                additions: String(detail.additions),
                deletions: String(detail.deletions),
              },
            )}
          </span>
        </div>
        <div class="mode-toggle" role="group">
          <button
            type="button"
            class={mode === 'inline' ? 'active' : ''}
            aria-pressed={mode === 'inline'}
            onClick={() => chooseMode('inline')}
          >
            {t('mode.inline', 'Inline')}
          </button>
          <button
            type="button"
            class={mode === 'split' ? 'active' : ''}
            aria-pressed={mode === 'split'}
            onClick={() => chooseMode('split')}
          >
            {t('mode.split', 'Side by side')}
          </button>
        </div>
      </div>

      {fileListOpen ? (
        <div class="file-index">
          <div class="file-index-head">
            {t('detail.file_list_heading', 'Changed files')}
          </div>
          {detail.files.length === 0 ? (
            <div class="file-index-empty">
              {t('detail.no_files', 'No changed files')}
            </div>
          ) : (
            detail.files.map((file, index) => (
              <button
                type="button"
                class="file-index-item"
                key={`${file.path}-${index}`}
                onClick={() => scrollToCard(file.path, index)}
              >
                <span class={`status-badge status-${file.status}`}>
                  {statusLabel(file.status)}
                </span>
                <span class="file-path">
                  <RenamePath oldPath={file.old_path} path={file.path} />
                </span>
                <span class="file-stats">
                  <span class="additions">+{file.additions}</span>
                  <span class="deletions">-{file.deletions}</span>
                </span>
              </button>
            ))
          )}
        </div>
      ) : null}

      <div class="file-cards">
        {detail.files.length === 0 ? (
          <div class="diff-note">{t('detail.no_files', 'No changed files')}</div>
        ) : (
          detail.files.map((file, index) => (
            <FileCard
              file={file}
              index={index}
              mode={mode}
              selected={selectedPath === file.path}
              shortId={detail.short_id}
              expanding={expanding.has(file.path)}
              key={`${file.path}-${index}`}
              onSelect={() => selectFile(file.path)}
              onExpand={() => expandFile(file.path)}
              onOpenFile={() => onOpenFile(file.path)}
            />
          ))
        )}
      </div>

      {detail.files.length < detail.total_files ? (
        <button
          type="button"
          class="btn load-more"
          disabled={loadMoreBusy}
          onClick={loadMore}
        >
          {loadMoreBusy
            ? t('detail.loading_more', 'Loading…')
            : t('detail.load_more', 'Load more files')}
        </button>
      ) : null}
    </article>
  );
}
