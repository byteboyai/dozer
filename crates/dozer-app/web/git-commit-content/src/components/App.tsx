import type { Payload } from '../types.ts';
import { t } from '../i18n.ts';
import { send } from '../ipc.ts';
import { CommitDetailView } from './CommitDetailView.tsx';
import { DiffView } from './DiffView.tsx';

export function App({
  payload,
  revision = 0,
}: {
  payload: Payload;
  revision?: number;
}) {
  const openFile = (path: string) => {
    if (payload.view.kind !== 'ready') return;
    send({ kind: 'open_file', commit: payload.view.detail.id, path });
  };

  let content;
  if (payload.view.kind === 'empty') {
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
        onOpenFile={openFile}
      />
    );
  }

  return (
    <div class="git-commit-root">
      {content}
    </div>
  );
}
