/** 卡片上显示的任务摘要上限(按字符,不是字节)。 */
export const PREVIEW_MAX_CHARS = 100;

/**
 * 去掉 Markdown 标记,只留正文文字,并把换行折成空格。
 * 不是完整的解析器:够覆盖任务里常见的写法(标题、强调、行内/围栏代码、链接、图片、
 * 引用、列表符号、分隔线、表格线、HTML 标签),剩下的原样保留。
 */
export function stripMarkdown(src: string): string {
  let s = src.replace(/\r\n?/g, '\n');
  // 围栏代码:去掉围栏行,保留里面的代码文字。
  s = s.replace(/^[ \t]*(`{3,}|~{3,})[^\n]*$/gm, '');
  // 图片/链接:留文字(图片留 alt)。引用式链接 [text][ref] 同样留文字。
  s = s.replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1');
  s = s.replace(/\[([^\]]*)\]\([^)]*\)/g, '$1');
  s = s.replace(/\[([^\]]*)\]\[[^\]]*\]/g, '$1');
  s = s.replace(/^[ \t]*\[[^\]]+\]:\s+\S+.*$/gm, '');
  // HTML 标签与自动链接尖括号。
  s = s.replace(/<\/?[a-zA-Z][^>]*>/g, '');
  s = s.replace(/<(https?:\/\/[^>\s]+)>/g, '$1');
  // 行首标记:标题、引用、分隔线、列表(含任务列表框)、表格分隔行。
  s = s.replace(/^[ \t]*(?:[-*_][ \t]*){3,}$/gm, '');
  s = s.replace(/^[ \t]*\|?[ \t]*:?-{2,}:?[ \t]*(?:\|[ \t]*:?-{2,}:?[ \t]*)*\|?[ \t]*$/gm, '');
  s = s.replace(/^[ \t]*#{1,6}[ \t]+/gm, '');
  s = s.replace(/^[ \t]*(?:>[ \t]?)+/gm, '');
  s = s.replace(/^[ \t]*(?:[-*+]|\d+[.)])[ \t]+(?:\[[ xX]\][ \t]+)?/gm, '');
  // 行内:代码、强调、删除线。
  s = s.replace(/`+([^`]*)`+/g, '$1');
  s = s.replace(/(\*\*|__)(.+?)\1/g, '$2');
  s = s.replace(/(^|[^\w*])\*(?!\s)([^*\n]+?)\*(?!\w)/g, '$1$2');
  s = s.replace(/(^|[^\w_])_(?!\s)([^_\n]+?)_(?!\w)/g, '$1$2');
  s = s.replace(/~~(.+?)~~/g, '$1');
  // 表格竖线、转义符。
  s = s.replace(/\s*\|\s*/g, ' ');
  s = s.replace(/\\([\\`*_{}[\]()#+\-.!|>~])/g, '$1');
  return s.replace(/\s+/g, ' ').trim();
}

/** 卡片显示用:去标记后超过 `max` 个字符就截断并加省略号。 */
export function cardPreview(src: string, max: number = PREVIEW_MAX_CHARS): string {
  const chars = Array.from(stripMarkdown(src));
  return chars.length > max ? `${chars.slice(0, max).join('')}…` : chars.join('');
}
