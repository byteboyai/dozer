// agent 与用户的正文 -> 已消毒的 HTML,原始 HTML 按文字显示。规则见共享渲染器。

import { Marked } from 'marked';
import DOMPurify from 'dompurify';
import { createMarkdownRenderer } from '../../../../dozer-ui/web/sanitized-markdown.ts';

export { escapeHtml } from '../../../../dozer-ui/web/sanitized-markdown.ts';

export const renderMarkdown = createMarkdownRenderer(
  { marked: new Marked(), purify: DOMPurify },
  { breaks: true, plain: true },
);
