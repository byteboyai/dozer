import { useLayoutEffect, useRef, useState } from 'preact/hooks';
import type { TraceData } from '../types.ts';
import { renderMarkdown } from '../markdown.ts';
import { t } from '../i18n.ts';

// 会话标题与总结。总结超过视口三分之一时折叠,给展开/收起入口。
export function Summary({ data }: { data: TraceData }) {
  const [expanded, setExpanded] = useState(false);
  const [overflows, setOverflows] = useState(false);
  const body = useRef<HTMLDivElement>(null);
  const text = data.summary_text?.trim();

  useLayoutEffect(() => {
    const measure = () => {
      const el = body.current;
      setOverflows(!!el && el.scrollHeight > window.innerHeight / 3 + 1);
    };
    measure();
    window.addEventListener('resize', measure);
    return () => window.removeEventListener('resize', measure);
  }, [text]);

  if (!data.summary_title && !text && !data.summary_error && !data.summaries_enabled) {
    return null;
  }
  return (
    <section class="summary">
      {data.summary_title && <h1 class="summary-title">{data.summary_title}</h1>}
      {text ? (
        <div
          ref={body}
          class={expanded ? 'summary-body md' : 'summary-body md collapsed'}
          dangerouslySetInnerHTML={{ __html: renderMarkdown(text) }}
        />
      ) : (
        data.summaries_enabled && (
          <p class="summary-empty">
            {t('trace.summary_empty', 'No summary has been generated for this conversation yet')}
          </p>
        )
      )}
      {data.summary_error && <p class="summary-error">{data.summary_error}</p>}
      {text && overflows && (
        <button type="button" class="summary-toggle" onClick={() => setExpanded(!expanded)}>
          {expanded ? t('trace.collapse', 'Collapse') : t('trace.expand', 'Expand')}
        </button>
      )}
    </section>
  );
}
