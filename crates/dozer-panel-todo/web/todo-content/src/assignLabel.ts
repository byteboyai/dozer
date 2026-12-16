import type { AgentInfo } from './types.ts';

/** 卡片指派按钮要显示的 agent;未指派或不在可指派列表里为 null。 */
export function assignedAgent(kind: string | null, agents: AgentInfo[]): AgentInfo | null {
  return agents.find((a) => a.kind === kind) ?? null;
}
