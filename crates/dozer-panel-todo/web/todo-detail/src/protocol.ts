// 宿主 <-> 详情页的消息形状与纯函数(可在 node 里单测,不碰 DOM)。

export interface DetailLabels {
  save: string;
  cancel: string;
  hint: string;
  empty: string;
  tooLong: string;
}

/** 宿主推来的整份状态。`colors` 是 CSS 变量名 -> 色值(宿主主题的真实取值)。 */
export interface DetailPayload {
  id: number;
  text: string;
  maxChars: number;
  scheme: 'dark' | 'light';
  labels: DetailLabels;
  colors: Record<string, string>;
}

export type OutEvent =
  | { kind: 'ready' }
  | { kind: 'close' }
  | { kind: 'edit_text'; id: number; text: string };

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
