import { useEffect, useState } from 'preact/hooks';
import type { TraceData } from '../types.ts';
import { t } from '../i18n.ts';

// 回合分页取:点了之后禁用,等宿主换上新数据再放开。
export function LoadMore({ data }: { data: TraceData }) {
  const [busy, setBusy] = useState(false);
  useEffect(() => setBusy(false), [data]);

  if (!data.has_more) return null;
  return (
    <button
      type="button"
      class="load-more"
      disabled={busy}
      onClick={() => {
        setBusy(true);
        window.ipc?.postMessage(
          JSON.stringify({ protocol_version: 1, payload: { kind: 'load_more' } }),
        );
      }}
    >
      {t('trace.load_more', 'Load more…')}
    </button>
  );
}
