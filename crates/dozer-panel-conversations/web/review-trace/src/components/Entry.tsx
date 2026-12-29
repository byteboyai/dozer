import type { AgentLabel, AiTurnData, ToolResult, TraceEntry } from '../types.ts';
import { AGENT_ICONS, ICONS } from '../agentIcons.ts';
import { renderMarkdown } from '../markdown.ts';
import { ToolResultRow } from './ToolResultRow.tsx';
import { TraceToggle } from './TraceToggle.tsx';
import { AvatarIcon } from './AvatarIcon.tsx';
import { t } from '../i18n.ts';

function roleLabel(kind: string): string {
  if (kind === 'ToolResult') return t('trace.role_tool_result', 'Tool result');
  return kind;
}

export function Entry({
  entry,
  agentLabel,
  agentColor,
}: {
  entry: TraceEntry;
  agentLabel?: AgentLabel;
  agentColor?: string | null;
}) {
  const kind = Object.keys(entry)[0] as 'Human' | 'AiTurn' | 'ToolResult';
  const isErrorResult = kind === 'ToolResult' && (entry as { ToolResult: ToolResult }).ToolResult.is_error;

  let head;
  if (kind === 'Human') {
    head = (
      <div class="msg-head">
        <AvatarIcon svg={ICONS.user} />
        <span>you</span>
      </div>
    );
  } else if (kind === 'AiTurn') {
    const icon = (agentLabel && AGENT_ICONS[agentLabel]) || ICONS.bot;
    head = (
      <div class="msg-head">
        <AvatarIcon svg={icon} color={agentColor ?? null} />
        <span>{agentLabel || 'AI'}</span>
      </div>
    );
  } else {
    head = (
      <div class="msg-head">
        <span class="avatar-dot" />
        <span>{roleLabel(kind)}</span>
      </div>
    );
  }

  return (
    <div class={`msg ${kind}${isErrorResult ? ' error' : ''}`}>
      {head}
      <div class="bubble">
        {kind === 'ToolResult' ? (
          <ToolResultRow result={(entry as { ToolResult: ToolResult }).ToolResult} />
        ) : null}
        {kind === 'Human' ? (
          <div class="text md" dangerouslySetInnerHTML={{ __html: renderMarkdown((entry as { Human: { text: string } }).Human.text) }} />
        ) : null}
        {kind === 'AiTurn' ? (
          <>
            {(entry as { AiTurn: { text?: string } }).AiTurn.text ? (
              <div
                class="text md"
                dangerouslySetInnerHTML={{ __html: renderMarkdown((entry as { AiTurn: { text: string } }).AiTurn.text) }}
              />
            ) : null}
            <TraceToggle v={(entry as { AiTurn: AiTurnData }).AiTurn} />
          </>
        ) : null}
      </div>
    </div>
  );
}
