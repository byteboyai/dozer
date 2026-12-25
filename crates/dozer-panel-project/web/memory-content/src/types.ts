// 与 `dozer-panel-project/src/memory_web.rs` 的载荷/事件同名同形,改一边要改另一边。

export interface Version {
  category: string;
  description: string;
  body: string;
}

export interface ActionButton {
  action: string;
  label: string;
  tone: 'primary' | 'danger' | 'plain';
}

export interface Payload {
  id: number;
  title: string;
  meta: string;
  actions: ActionButton[];
  delete_confirm: { text: string; hint: string | null; confirm: string; cancel: string } | null;
  notes: { tone: 'dim' | 'warn'; text: string }[];
  current: Version;
  revision: (Version & { heading: string }) | null;
  editing:
    | (Version & {
        conflict: { text: string; overwrite: string | null } | null;
        can_save: boolean;
      })
    | null;
  history: string[];
  labels: Record<
    'current' | 'history' | 'category' | 'description' | 'body' | 'save' | 'cancel',
    string
  >;
}

export interface Envelope {
  protocol_version: number;
  revision: number;
  payload: Payload;
}

type Draft = { id: number } & Version;

export type OutEvent =
  | { kind: 'ready' }
  | { kind: 'failed'; reason: string }
  | { kind: 'action'; id: number; action: string }
  | ({ kind: 'draft' } & Draft)
  | ({ kind: 'save' } & Draft)
  | ({ kind: 'overwrite' } & Draft)
  | { kind: 'edit_cancel' | 'delete_confirm' | 'delete_cancel'; id: number };
