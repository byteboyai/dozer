// Markdown -> 已消毒的 HTML。任务正文来自用户/agent,不可信:
// - marked 只负责语法转换;
// - DOMPurify 去掉脚本/样式/表单/图片等一切可执行或会发请求的内容;
// - 本地路径(链接或行内代码)只记下 `data-path`;是否可点要等宿主确认文件存在,
//   http(s) 链接不处理。链接一律去掉 href。
// - 页面 CSP 另外禁了网络,这里是第二道。

import { marked } from 'marked';
import DOMPurify from 'dompurify';
import { parseCodeRef, parseHref } from './protocol.ts';

marked.setOptions({ gfm: true, breaks: false });

let hooked = false;
function installHooks(): void {
  if (hooked) return;
  hooked = true;
  // 必须在属性清洗之前读 href:`main.rs:42` 这种会被当成未知协议直接删掉。
  DOMPurify.addHook('uponSanitizeElement', (node) => {
    const el = node as Element;
    let ref = null;
    if (el.nodeName === 'A') ref = parseHref(el.getAttribute('href') ?? '');
    else if (el.nodeName === 'CODE' && el.parentNode?.nodeName !== 'PRE') ref = parseCodeRef(el.textContent ?? '');
    else return;
    if (!ref) return;
    el.setAttribute('data-path', ref.path);
    if (ref.line !== null) el.setAttribute('data-line', String(ref.line));
  });
  DOMPurify.addHook('afterSanitizeAttributes', (node) => {
    if (node.tagName !== 'A') return;
    node.removeAttribute('href');
    node.removeAttribute('target');
    node.setAttribute('class', 'md-link');
  });
}

export function renderMarkdown(source: string): string {
  installHooks();
  const raw = marked.parse(source, { async: false }) as string;
  return DOMPurify.sanitize(raw, {
    USE_PROFILES: { html: true },
    FORBID_TAGS: ['style', 'script', 'form', 'input', 'button', 'textarea', 'select', 'img', 'iframe', 'object', 'embed', 'link', 'meta'],
    FORBID_ATTR: ['style', 'srcset', 'src', 'onerror', 'onload'],
  });
}
