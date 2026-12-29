// 任务正文 -> 已消毒的 HTML。本地路径(链接或行内代码)只记下 `data-path`;
// 是否可点要等宿主确认文件存在,http(s) 链接不处理。规则见共享渲染器。

import { Marked } from 'marked';
import DOMPurify from 'dompurify';
import { createMarkdownRenderer } from '../../../../dozer-ui/web/sanitized-markdown.ts';
import { parseCodeRef, parseHref } from './protocol.ts';

export const renderMarkdown = createMarkdownRenderer(
  { marked: new Marked(), purify: DOMPurify },
  { breaks: false, plain: false, pathRefs: { href: parseHref, code: parseCodeRef } },
);
