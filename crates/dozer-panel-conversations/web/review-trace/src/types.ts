export type AgentLabel =
  | 'claude'
  | 'codebuddy'
  | 'opencode'
  | 'codex'
  | 'aider'
  | 'goose'
  | 'v8agent'
  | 'shell';

export interface ToolCall {
  summary: string;
  input_json?: string;
  id?: string;
}

export interface ToolResult {
  content: string;
  is_error: boolean;
  call_id?: string;
}

export interface AiTurnData {
  text?: string;
  thinking_text?: string;
  tool_calls?: ToolCall[];
  tool_results?: ToolResult[];
  tokens_in?: number;
  tokens_out?: number;
  tokens_cache_read?: number;
  tokens_cache_write?: number;
}

export type TraceEntry =
  | { Human: { text: string } }
  | { AiTurn: AiTurnData }
  | { ToolResult: ToolResult };

export interface LinkedTodo {
  todo_id: number;
  title: string;
  state: 'pending' | 'suggested' | 'in_progress' | 'blocked' | 'review' | 'done';
}

export interface TraceData {
  agent_label?: AgentLabel;
  /** 宿主按当前主题解析后的 agent 颜色(如 #47DEF0)。 */
  agent_color?: string | null;
  summary_title?: string | null;
  summary_text?: string | null;
  summary_error?: string | null;
  summaries_enabled?: boolean;
  entries: TraceEntry[];
  /** 这次对话做过的任务;没有时缺省。 */
  linked_todos?: LinkedTodo[];
  /** 宿主没有任务面板:只显示,不可点。 */
  linked_todos_static?: boolean;
  /** 还有后续回合可取。 */
  has_more?: boolean;
}
