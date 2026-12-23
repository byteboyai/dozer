// 重读磁盘时的判定(纯函数,便于单测)。
//
// 页面里的正文可能有两处来源:页面里的 CodeMirror 缓冲(可能已被用户改过),
// 以及磁盘上的新内容。规则:
// - 有未保存改动 ⇒ 绝不覆盖(交给 Rust 侧进冲突态,由用户选保留/重载);
// - 正文与磁盘一致 ⇒ 什么都不做(保住撤销历史、光标与折叠);
// - 其余 ⇒ 用新内容替换。

/** 把 CRLF / CR 归一成 LF;CodeMirror 的 doc 本来就是这样存的。 */
export function normalizeLineEndings(text: string): string {
  return text.replace(/\r\n?/g, '\n');
}

export type ReloadDecision = 'refuse' | 'unchanged' | 'replace';

export function reloadDecision(state: {
  dirty: boolean;
  current: string;
  next: string;
}): ReloadDecision {
  if (state.dirty) return 'refuse';
  return normalizeLineEndings(state.current) === normalizeLineEndings(state.next)
    ? 'unchanged'
    : 'replace';
}
