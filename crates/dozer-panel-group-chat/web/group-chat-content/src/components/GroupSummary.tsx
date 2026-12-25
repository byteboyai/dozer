import { useLayoutEffect, useRef, useState } from 'preact/hooks';
import type { Summary } from '../types.ts';
import { renderMarkdown } from '../markdown.ts';
import { t } from '../i18n.ts';

// 固定在消息列表上方的总结区:消息列表打开时停在底部,跟着滚动会看不到总结。
export function GroupSummary({ topic, summary }: { topic: string; summary: Summary }) {
  const [expanded, setExpanded] = useState(false);
  const [overflows, setOverflows] = useState(false);
  const body = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    // 只在收起时量:展开后不再裁切,量出来会把"收起"按钮弄丢。
    if (expanded) return;
    const measure = () => {
      const el = body.current;
      setOverflows(!!el && el.scrollHeight > el.clientHeight + 1);
    };
    measure();
    window.addEventListener('resize', measure);
    return () => window.removeEventListener('resize', measure);
  }, [summary.text, expanded]);

  return (
    <section class={expanded ? 'gc-summary is-expanded' : 'gc-summary'}>
      <h1 class="gc-summary-title">{topic}</h1>
      {summary.text && (
        // renderMarkdown 先整体转义再拼标签,同消息正文。
        <div
          ref={body}
          class="gc-summary-body gc-body"
          dangerouslySetInnerHTML={{ __html: renderMarkdown(summary.text) }}
        />
      )}
      {summary.text && summary.uncovered > 0 && (
        <p class="gc-summary-note">
          {t('summary.uncovered', '{count} new messages not summarized', {
            count: String(summary.uncovered),
          })}
        </p>
      )}
      {summary.error && <p class="gc-summary-error">{summary.error}</p>}
      {summary.text && overflows && (
        <button type="button" class="gc-summary-toggle" onClick={() => setExpanded(!expanded)}>
          {expanded ? t('summary.collapse', 'Collapse') : t('summary.expand', 'Expand')}
        </button>
      )}
    </section>
  );
}
