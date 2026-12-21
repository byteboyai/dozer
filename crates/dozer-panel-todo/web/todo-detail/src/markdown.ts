// Markdown -> 已消毒的 HTML。任务正文来自用户/agent,不可信:
// - marked 只负责语法转换;
// - DOMPurify 去掉脚本/样式/表单/图片等一切可执行或会发请求的内容;
// - 链接在这里一律变成不可点的文字(宿主不在应用内打开外部地址);
// - 页面 CSP 另外禁了网络,这里是第二道。

import { marked } from 'marked';
import DOMPurify from 'dompurify';

marked.setOptions({ gfm: true, breaks: false });

let hooked = false;
function installHooks(): void {
  if (hooked) return;
  hooked = true;
  DOMPurify.addHook('afterSanitizeAttributes', (node) => {
    if (node.tagName === 'A') {
      node.removeAttribute('href');
      node.removeAttribute('target');
      node.setAttribute('class', 'md-link');
    }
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
