export type AgentKey =
  | 'claude'
  | 'codex'
  | 'codebuddy'
  | 'opencode'
  | 'qodercn'
  | 'doubao'
  | 'aider'
  | 'goose'
  | 'v8agent'
  | 'unknown'
  | 'shell';
export type StatusKey = 'queued' | 'running' | 'done' | 'failed' | 'cancelled';
export type AuthorKind = 'human' | 'member' | 'system';

export interface Author {
  kind: AuthorKind;
  /** "你" / "@handle" / "已移除成员" / "系统" */
  label: string;
  /** "Claude" / "Codex",成员消息才有 */
  agent_label: string | null;
  /** 成员 agent 类型(图标表键),成员消息才有 */
  agent: AgentKey | null;
  /** 宿主按主题解析后的 agent 专属色 */
  agent_color: string | null;
  /** 0..3,已移除成员/非成员为 null */
}

export interface Member {
  id: number;
  agent: AgentKey;
  agent_label: string;
  /** 宿主按主题解析后的 agent 专属色 */
  agent_color: string;
  handle: string;
  role_prompt: string;
}

export interface Group {
  id: number;
  topic: string;
  turn_taking: boolean;
  members: Member[];
}

export interface Message {
  id: number;
  seq: number;
  author: Author;
  text: string;
  /** human/系统消息为 null */
  status: StatusKey | null;
  reason: string | null;
  duration_ms: number | null;
}

export interface Summary {
  text: string | null;
  uncovered: number;
  generating: boolean;
  error: string | null;
}

export interface ViewPayload {
  project_id: number;
  loaded: boolean;
  groups: Group[];
  selected_group_id: number | null;
  messages: Message[];
  /** 没有总结、没在生成、也没有错误时为 null */
  summary: Summary | null;
  hint: string | null;
  running: boolean;
  /** 输入框高度(px),与 Todo 新增任务框共用同一个值 */
  composer_height_px: number;
}

export type CancelScope = 'turn' | 'round';

export type OutEvent =
  | { kind: 'ready' }
  | { kind: 'failed'; reason: string }
  | { kind: 'add_member'; group_id: number; agent: AgentKey; handle: string; role_prompt: string }
  | { kind: 'update_member'; member_id: number; handle: string; role_prompt: string }
  | { kind: 'remove_member'; member_id: number }
  | { kind: 'post'; group_id: number; text: string }
  | { kind: 'cancel'; group_id: number; scope: CancelScope }
  | { kind: 'retry'; message_id: number }
  | { kind: 'set_turn_taking'; group_id: number; enabled: boolean };
