// 宿主 <-> 详情页的消息形状与纯函数(可在 node 里单测,不碰 DOM)。

export interface DetailLabels {
  save: string;
  cancel: string;
  hint: string;
  empty: string;
  tooLong: string;
  back: string;
  openInPreview: string;
  truncated: string;
  tabTask: string;
  tabRequirements: string;
  tabSessions: string;
  tabCommits: string;
  tabEmpty: string;
  linksConfirmed: string;
  linksPossible: string;
  linksReviewed: string;
  linksRejected: string;
  linksDisputed: string;
  linksSelfReview: string;
  linksUncommitted: string;
  linksFiles: string;
  linksRunning: string;
  linksOpen: string;
  requirementsOther: string;
  requirementsNewChanges: string;
  requirementsTextChanged: string;
}

export type Verdict = 'met' | 'unmet' | 'unclear';

export interface RequirementBlock {
  agent: string;
  self_review: boolean;
  created_ms: number;
  new_changes: boolean;
  text_changed: boolean;
  items: { requirement: string; verdict: Verdict; reason: string }[];
}

export function verdictMark(verdict: Verdict): string {
  return verdict === 'met' ? '✓' : verdict === 'unmet' ? '✗' : '?';
}

export interface LinkedCommit {
  sha: string;
  short: string;
  summary: string;
  files: number;
  review?: ReviewMark | null;
}

export interface ReviewMark {
  belongs: boolean;
  reason: string;
  agent: string;
  self_review: boolean;
}

export interface LinkedSession {
  agent: string;
  started_ms: number;
  ended_ms: number | null;
  conversation_id: string | null;
}

export interface DetailLinks {
  sessions: LinkedSession[];
  confirmed: LinkedCommit[];
  possible: LinkedCommit[];
  reviewed: LinkedCommit[];
  rejected: LinkedCommit[];
  uncommitted: number | null;
  error: string | null;
  /** 宿主打不开提交:提交行只显示。 */
  commits_static?: boolean;
  /** agent 对任务要求的复核,他人在前。 */
  requirement_reviews?: RequirementBlock[];
}

export const DETAIL_TABS = ['task', 'requirements', 'sessions', 'commits'] as const;
export type DetailTab = (typeof DETAIL_TABS)[number];
export const TAB_LABELS = {
  task: 'tabTask',
  requirements: 'tabRequirements',
  sessions: 'tabSessions',
  commits: 'tabCommits',
} as const satisfies Record<DetailTab, keyof DetailLabels>;

/** "关联提交"页签是否有内容。 */
export function hasCommitWork(links: DetailLinks): boolean {
  return (
    links.confirmed.length + links.possible.length + links.reviewed.length + links.rejected.length > 0 ||
    !!links.uncommitted ||
    !!links.error
  );
}

export interface CommitGroup {
  title: string;
  commits: LinkedCommit[];
}

/** 确定的排前面,"可能"的单独成组;空组不出现。 */
export function linkGroups(
  links: DetailLinks | null | undefined,
  labels: Pick<DetailLabels, 'linksConfirmed' | 'linksReviewed' | 'linksPossible'>,
): CommitGroup[] {
  if (!links) return [];
  return [
    { title: labels.linksConfirmed, commits: links.confirmed },
    { title: labels.linksReviewed, commits: links.reviewed },
    { title: labels.linksPossible, commits: links.possible },
  ].filter((group) => group.commits.length > 0);
}

/** 说明里写明属于本任务、复核却认为无关:要提醒,归属不变。 */
export function isDisputed(links: DetailLinks, commit: LinkedCommit): boolean {
  return links.confirmed.includes(commit) && commit.review?.belongs === false;
}

export function fillCount(template: string, count: number): string {
  return template.replace('{count}', String(count));
}

/** 宿主推来的整份状态。`colors` 是 CSS 变量名 -> 色值(宿主主题的真实取值)。 */
export interface DetailFilePayload {
  rel_path: string;
  line: number | null;
  text: string | null;
  notice: string | null;
  kind: 'code' | 'markdown' | 'unsupported';
}

export interface DetailPayload {
  id: number;
  text: string;
  /** agent 的受阻原因或待验收说明,显示在正文上方。 */
  note: string | null;
  noteBlocked: boolean;
  maxChars: number;
  scheme: 'dark' | 'light';
  labels: DetailLabels;
  colors: Record<string, string>;
  /** 正文引用里确实存在于项目内的路径(宿主核对后回填)。 */
  paths: string[];
  file: DetailFilePayload | null;
  links?: DetailLinks | null;
}

export type OutEvent =
  | { kind: 'ready' }
  | { kind: 'close' }
  | { kind: 'edit_text'; id: number; text: string }
  | { kind: 'open_file'; path: string; line: number | null }
  | { kind: 'open_in_preview' }
  | { kind: 'check_paths'; paths: string[] }
  | { kind: 'edit_dirty'; dirty: boolean }
  | { kind: 'close_file' }
  | { kind: 'tab_activated' }
  | { kind: 'open_commit'; sha: string }
  | { kind: 'open_session'; conversation_id: string; agent: string };

export type EditCheck =
  | { ok: true; text: string }
  | { ok: false; reason: 'empty' | 'too_long' | 'unchanged' };

/** 保存前校验:与 Rust 侧 `clean_text` 同口径(去首尾空白、非空、按字符数封顶)。 */
export function checkEdit(draft: string, original: string, maxChars: number): EditCheck {
  const text = draft.trim();
  if (text.length === 0) return { ok: false, reason: 'empty' };
  if ([...text].length > maxChars) return { ok: false, reason: 'too_long' };
  if (text === original.trim()) return { ok: false, reason: 'unchanged' };
  return { ok: true, text };
}

/** 从链接地址/反引号片段里抽出本地相对路径与可选 `:行号`。
 * 带 scheme、绝对路径、`~`、`..` 一律不认;是否真的存在由宿主核对。 */
export function parsePathRef(raw: string): { path: string; line: number | null } | null {
  let s = raw.trim();
  let line: number | null = null;
  const suffix = /^(.+?):(\d+)$/.exec(s);
  if (suffix && Number(suffix[2]) > 0) {
    s = suffix[1]!;
    line = Number(suffix[2]);
  }
  if (!s || s.startsWith('/') || s.startsWith('~')) return null;
  if (/[\u0000-\u001f<>:"|?*\\#]/.test(s)) return null;
  if (s.split('/').includes('..') || s.endsWith('/')) return null;
  return { path: s, line };
}

/** 链接地址版:marked 会把中文、空格百分号编码,先解回来。 */
export function parseHref(href: string): { path: string; line: number | null } | null {
  try {
    return parsePathRef(decodeURI(href));
  } catch {
    return null;
  }
}

/** 行内代码版:只有长得像路径(带目录或扩展名)的才算,避免把每个标识符都拿去核对。 */
export function parseCodeRef(text: string): { path: string; line: number | null } | null {
  const ref = parsePathRef(text);
  return ref && /\/|\.[A-Za-z0-9]{1,10}$/.test(ref.path) ? ref : null;
}

/** 大文件只渲染一段行,保证目标行落在段内。返回 `[start, end)`(0 起)。 */
export function lineWindow(total: number, target: number | null, max: number): [number, number] {
  if (total <= max) return [0, total];
  const wanted = (target ?? 1) - 1 - Math.floor(max / 2);
  const start = Math.min(Math.max(wanted, 0), total - max);
  return [start, start + max];
}

/** 悬停元素 -> 要宿主设的鼠标光标名。 */
export function cursorName(kind: 'button' | 'text' | 'other'): string {
  return kind === 'button' ? 'pointer' : kind === 'text' ? 'text' : 'default';
}

/** 事件序列化成宿主 IPC 的一行 JSON;光标消息的形状与 Rust 侧前缀匹配保持一致。 */
export function encodeEvent(event: OutEvent): string {
  return JSON.stringify(event);
}

export function encodeCursor(name: string): string {
  return `{"kind":"cursor","value":"${name}"}`;
}
