import { useEffect, useRef, useState } from 'preact/hooks';
import type { Payload } from '../types.ts';
import { t } from '../i18n.ts';
import { send } from '../ipc.ts';
import { CommitDetailView } from './CommitDetailView.tsx';
import { FileView } from './FileView.tsx';
import { DiffView } from './DiffView.tsx';

interface FileRequest {
  commit: string;
  path: string;
  shortId: string;
}

export function App({
  payload,
  revision = 0,
  nowSeconds,
}: {
  payload: Payload;
  revision?: number;
  nowSeconds?: number;
}) {
  const [fileRequest, setFileRequest] = useState<FileRequest | null>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const savedScrollRef = useRef(0);
  const activeCommitId =
    payload.view.kind === 'ready' ? payload.view.detail.id : null;

  useEffect(() => {
    setFileRequest(null);
  }, [activeCommitId]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    if (fileRequest) el.scrollTop = 0;
    else el.scrollTop = savedScrollRef.current;
  }, [fileRequest]);

  const openFile = (path: string) => {
    if (payload.view.kind !== 'ready') return;
    const detail = payload.view.detail;
    savedScrollRef.current = scrollRef.current?.scrollTop ?? 0;
    setFileRequest({ commit: detail.id, path, shortId: detail.short_id });
    send({ kind: 'open_file', commit: detail.id, path });
  };

  const now = nowSeconds ?? Math.floor(Date.now() / 1000);
  let content;
  if (fileRequest) {
    content = (
      <FileView
        view={payload.full_file}
        path={fileRequest.path}
        shortId={fileRequest.shortId}
        onBack={() => setFileRequest(null)}
      />
    );
  } else if (payload.view.kind === 'empty') {
    content = (
      <div class="placeholder">
        {t('detail.empty', 'Select a commit to view changes')}
      </div>
    );
  } else if (payload.view.kind === 'loading') {
    content = (
      <div class="placeholder">
        {t('detail.loading', 'Loading commit {short}…', {
          short: payload.view.short_id,
        })}
      </div>
    );
  } else if (payload.view.kind === 'error') {
    content = (
      <div class="placeholder error">{payload.view.message}</div>
    );
  } else if (payload.view.kind === 'file_diff') {
    // 文件历史弹窗:只显示单个文件的「当前 vs 选中版本」diff,复用提交详情
    // 的 DiffView/样式(并排、+/− 着色、@@ 分段、行号、横向滚动条)。
    content = (
      <section class="file-card file-diff-card">
        <DiffView
          body={payload.view.body}
          mode={payload.mode}
          expanding={false}
          expandable={false}
          expandError={null}
          onExpand={() => {}}
        />
      </section>
    );
  } else {
    content = (
      <CommitDetailView
        detail={payload.view.detail}
        mode={payload.mode}
        selectedFile={payload.selected_file}
        revision={revision}
        nowSeconds={now}
        onOpenFile={openFile}
      />
    );
  }

  return (
    <div class="git-commit-root" ref={scrollRef}>
      {content}
    </div>
  );
}
