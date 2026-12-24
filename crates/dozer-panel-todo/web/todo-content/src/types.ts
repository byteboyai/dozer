export type TodoState = 'pending' | 'in_progress' | 'suspended' | 'blocked' | 'review' | 'done';
export type SegmentKey = 'active' | 'paused' | 'done';
export type StatusFilter = 'all' | TodoState;

export interface TodoCard {
  id: number;
  text: string;
  state: TodoState;
  segment: SegmentKey;
  /** "MM-DD" 或 null */
  plan_date: string | null;
  /** 已完成时的完成日期("MM-DD"),否则 null */
  completed_label: string | null;
  completed_at_ms?: number;
  category_id: number | null;
  /** null = 未分类 */
  category_name: string | null;
  /** AgentKind 的 snake_case 字符串,如 "claude" */
  assigned_agent: string | null;
  has_dispatch: boolean;
  /** 创建者:"user" / agent 标签 / "external" / null(未知) */
  created_by: string | null;
  /** 最后改动文字或状态的人,取值同 created_by */
  updated_by: string | null;
}

export interface CategoryRow {
  id: number;
  name: string;
  parent_id: number | null;
  depth: number;
}

export interface TodayInfo {
  year: number;
  month: number;
  day: number;
}

export interface ViewPayload {
  project_id: number;
  /** all | uncategorized | node:<id> */
  category_key: string;
  items: TodoCard[];
  categories: CategoryRow[];
  add_height_px: number;
  /** 上次网页回存的视图状态(JSON 字符串) */
  ui_state?: string;
  /** 最近一次添加失败的内容;seq 变化时填回添加框 */
  add_failed?: { seq: number; text: string; category_id: number | null; plan_date: string | null };
  today: TodayInfo;
  /** Rust 在新增后高亮的卡片 id(沿用 Flash 计时),否则 null */
  selected_id: number | null;
  /** 每次 Rust 要求"滚回顶部"时递增 */
  scroll_nonce: number;
  /** 原生顶栏页签决定:list / board */
  view: 'list' | 'board';
}

export type SetStatusTarget = TodoState;

export type OutEvent =
  | { kind: 'ready' }
  | { kind: 'failed'; reason: string }
  | { kind: 'add'; text: string; category_id: number | null; plan_date: string | null }
  | { kind: 'toggle'; id: number }
  | { kind: 'edit_text'; id: number; text: string }
  | { kind: 'reorder'; id: number; after_id: number | null }
  | { kind: 'set_status'; id: number; state: SetStatusTarget }
  | { kind: 'set_plan_date'; id: number; date: string }
  | { kind: 'send_to_agent'; id: number }
  | { kind: 'set_category'; id: number; category_id: number | null }
  | { kind: 'open_detail'; id: number; group?: number[] }
  | { kind: 'add_height'; px: number }
  | { kind: 'ui_state'; project_id: number; state: string };
