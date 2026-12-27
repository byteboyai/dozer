export type DiffMode = 'split' | 'inline';

export type ChangeKind =
  | 'added'
  | 'modified'
  | 'deleted'
  | 'renamed'
  | 'copied'
  | 'type_change';

export type LineKind = 'context' | 'added' | 'removed' | 'no_newline';

export interface DiffLine {
  kind: LineKind;
  old_no: number | null;
  new_no: number | null;
  text: string;
  truncated: boolean;
}

export interface Hunk {
  header: string;
  lines: DiffLine[];
}

export type DiffBody =
  | { kind: 'hunks'; hunks: Hunk[] }
  | { kind: 'binary' }
  | { kind: 'too_large' }
  | { kind: 'deferred' };

export interface FileCard {
  path: string;
  old_path: string | null;
  status: ChangeKind;
  additions: number;
  deletions: number;
  body: DiffBody;
  expandable: boolean;
  expand_error: string | null;
}

export interface CommitParent {
  id: string;
  short_id: string;
}

export interface Refs {
  branches: string[];
  tags: string[];
  truncated: boolean;
}

export interface CommitTask {
  id: number;
  title: string;
  state: 'pending' | 'in_progress' | 'review' | 'blocked' | 'done' | 'suggested';
  possible: boolean;
  verdict: boolean | null;
  by_review_only: boolean;
  /** 宿主没有任务面板:只显示,不可点。 */
  static_row?: boolean;
}

export interface CommitDetail {
  id: string;
  short_id: string;
  title: string;
  body: string;
  author_name: string | null;
  author_email: string | null;
  time_unix: number;
  parents: CommitParent[];
  refs: Refs;
  additions: number;
  deletions: number;
  total_files: number;
  files: FileCard[];
  tasks: CommitTask[];
}

export type FileView =
  | { kind: 'loading'; path: string }
  | {
      kind: 'text';
      path: string;
      text: string;
      truncated: boolean;
      shown_lines: number;
      total_lines: number;
    }
  | { kind: 'binary'; path: string }
  | { kind: 'too_large'; path: string; bytes: number }
  | { kind: 'not_utf8'; path: string }
  | { kind: 'not_a_file'; path: string }
  | { kind: 'missing'; path: string }
  | { kind: 'error'; path: string; message: string };

export type CommitView =
  | { kind: 'empty' }
  | { kind: 'loading'; commit: string; short_id: string }
  | { kind: 'error'; message: string }
  | { kind: 'ready'; detail: CommitDetail }
  | { kind: 'file_diff'; path: string; short_id: string; body: DiffBody };

export interface Payload {
  mode: DiffMode;
  selected_file: string | null;
  view: CommitView;
  full_file: FileView | null;
}

export type OutEvent =
  | { kind: 'ready' }
  | { kind: 'select_file'; commit: string; path: string }
  | { kind: 'expand_file'; commit: string; path: string }
  | { kind: 'load_more'; commit: string }
  | { kind: 'open_file'; commit: string; path: string }
  | { kind: 'open_task'; commit: string; todo_id: number }
  | { kind: 'open_commit'; commit: string; target: string }
  | { kind: 'set_mode'; mode: DiffMode };
