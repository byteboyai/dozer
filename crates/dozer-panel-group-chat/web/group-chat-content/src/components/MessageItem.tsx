import { useEffect, useState } from 'preact/hooks';
import type { Message } from '../types.ts';
import { send } from '../ipc.ts';
import { cancelEvent } from '../events.ts';
import { renderMarkdown } from '../markdown.ts';
import { formatDuration, formatElapsed, runningPhase } from '../format.ts';
import { t } from '../i18n.ts';
import { AGENT_ICONS, ICONS } from '../agentIcons.ts';

function statusLabel(status: string): string {
  switch (status) {
    case 'queued':
      return t('status.queued', 'Queued');
    case 'running':
      return t('status.running', 'Speaking');
    case 'failed':
      return t('status.failed', 'Failed');
    case 'cancelled':
      return t('status.cancelled', 'Cancelled');
    default:
      return status;
  }
}

// 消息首次以 running 出现的客户端时刻;模块级是为了列表重渲/重挂载不让计时归零。
const runningSince = new Map<number, number>();

/** 发言中的阶段 + 已等待时长,每秒刷新;还没有正文时才显示(正文流入后无需再占位)。 */
function RunningIndicator({ id }: { id: number }) {
  if (!runningSince.has(id)) runningSince.set(id, Date.now());
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);
  const elapsed = now - (runningSince.get(id) ?? now);
  return (
    <div class="gc-progress" role="status">
      <span class="gc-dots" aria-hidden="true"><i /><i /><i /></span>
      {runningPhase(elapsed)}…
      <span class="gc-dim">{formatElapsed(elapsed)}</span>
    </div>
  );
}

export function MessageItem({
  m, groupId, onPushTodo,
}: { m: Message; groupId: number; onPushTodo: (m: Message) => void }) {
  const isHuman = m.author.kind === 'human';
  const isSystem = m.author.kind === 'system';
  const pending = m.status === 'queued' || m.status === 'running';
  const canRetry = m.status === 'failed' || m.status === 'cancelled';
  const canPush = !pending && m.todo_id === null && m.text.trim() !== '';
  const colorClass = isHuman
    ? 'is-human'
    : isSystem
      ? 'gc-c-none'
      : m.author.color_slot !== null
        ? `gc-c${m.author.color_slot}`
        : 'gc-c-none';
  const dur = formatDuration(m.duration_ms);
  const icon = isHuman
    ? ICONS.user
    : (m.author.agent && AGENT_ICONS[m.author.agent]) || ICONS.bot;
  const iconColor = isHuman ? null : m.author.agent_color;
  const hasBubble = m.text !== '' || (m.status === 'running' && m.text === '');

  return (
    <div class={`gc-msg ${colorClass}`} data-seq={m.seq}>
      <div class="gc-msg-head">
        <span
          class="gc-avatar-icon"
          style={iconColor ? { color: iconColor } : undefined}
          dangerouslySetInnerHTML={{ __html: icon }}
        />
        <span class="gc-author">{m.author.label}</span>
        {m.author.agent_label && <span class="gc-agent">{m.author.agent_label}</span>}
        {m.status && m.status !== 'done' && (
          <span class={`gc-status is-${m.status}`}>
            {m.status === 'running' && <span class="gc-dots" aria-hidden="true"><i /><i /><i /></span>}
            {statusLabel(m.status)}
          </span>
        )}
        {dur && m.status === 'done' && <span class="gc-dim">{dur}</span>}
      </div>
      {m.status === 'failed' && m.reason && <div class="gc-reason">{m.reason}</div>}
      {hasBubble && (
        <div class="gc-bubble">
          {m.status === 'running' && m.text === '' && <RunningIndicator id={m.id} />}
          {m.text !== '' && (
            <div class="gc-body" dangerouslySetInnerHTML={{ __html: renderMarkdown(m.text) }} />
          )}
        </div>
      )}
      <div class="gc-msg-actions">
        {m.status === 'running' && (
          <button class="gc-link" onClick={() => send(cancelEvent(groupId, 'turn'))}>
            {t('message.stop', 'Stop')}
          </button>
        )}
        {canRetry && (
          <button class="gc-link" onClick={() => send({ kind: 'retry', message_id: m.id })}>{t('message.retry', 'Retry')}</button>
        )}
        {canPush && (
          <button class="gc-link" onClick={() => onPushTodo(m)}>{t('message.push_todo', 'To to-do')}</button>
        )}
        {m.todo_id !== null && (
          <button class="gc-link gc-badge" onClick={() => send({ kind: 'open_todo', todo_id: m.todo_id! })}>
            {t('message.pushed_todo', 'Added to to-do ↗')}
          </button>
        )}
      </div>
    </div>
  );
}
