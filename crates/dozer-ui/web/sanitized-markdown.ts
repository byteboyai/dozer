// 任务详情、群聊、会话、记忆四个网页共用的 Markdown 渲染器。正文来自用户和
// agent,不可信:marked 只做语法转换,DOMPurify 去掉一切可执行或会发请求的内容,
// 任何页面的输出都不带 href。页面 CSP 另外禁了网络,这里是第二道。
//
// `marked` 与 `DOMPurify` 由各页面包注入:本文件在任何 npm 包之外,直接 import
// 第三方库时解析不到。

export interface PathRef {
  path: string;
  line: number | null;
}

export interface MarkedLike {
  use(extension: object): unknown;
  parse(source: string, options: { async: false }): string | Promise<string>;
}

export interface PurifyLike {
  isSupported: boolean;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  addHook(entry: any, hook: (node: any) => void): void;
  sanitize(dirty: string, config: object): string;
}

export interface MarkdownDeps {
  marked: MarkedLike;
  purify: PurifyLike;
}

export interface MarkdownOptions {
  /** 单个换行是否换行。 */
  breaks: boolean;
  /**
   * 没有点击处理的只读页面:原始 HTML 按文字显示(否则正文里的 `Vec<u8>` 会
   * 消失),链接写成 `文字 (网址)`,图片显示原文。
   */
  plain: boolean;
  /** `plain` 为 false 时用:从链接 href 或行内代码里认出本地路径。 */
  pathRefs?: { href(v: string): PathRef | null; code(v: string): PathRef | null };
}

const ESCAPES: Record<string, string> = {
  '&': '&amp;',
  '<': '&lt;',
  '>': '&gt;',
  '"': '&quot;',
  "'": '&#39;',
};

export function escapeHtml(s: string): string {
  return s.replace(/[&<>"']/g, (c) => ESCAPES[c]);
}

const SANITIZE = {
  USE_PROFILES: { html: true },
  FORBID_TAGS: ['style', 'script', 'form', 'input', 'button', 'textarea', 'select', 'img', 'iframe', 'object', 'embed', 'link', 'meta'],
  FORBID_ATTR: ['style', 'srcset', 'src', 'onerror', 'onload'],
};

/* eslint-disable @typescript-eslint/no-explicit-any */
const PLAIN_RENDERER = {
  html(token: any): string {
    const text = escapeHtml(token.text.replace(/\n+$/, '')).replace(/\n/g, '<br>');
    return token.block ? `<p>${text}</p>` : text;
  },
  link(this: any, token: any): string {
    const text: string = this.parser.parseInline(token.tokens);
    const bare = token.href === token.text || token.href === `mailto:${token.text}`;
    return bare ? text : `${text} (${escapeHtml(token.href)})`;
  },
  image(token: any): string {
    return escapeHtml(token.raw);
  },
  checkbox(token: any): string {
    return token.checked ? '[x] ' : '[ ] ';
  },
};

export function createMarkdownRenderer(
  { marked, purify }: MarkdownDeps,
  options: MarkdownOptions,
): (source: string) => string {
  let installed = false;
  // 首次渲染时才安装:模块在没有 DOM 的环境里也要能导入。
  function install(): void {
    if (installed) return;
    installed = true;
    marked.use({
      gfm: true,
      breaks: options.breaks,
      ...(options.plain ? { renderer: PLAIN_RENDERER } : {}),
    });
    const refs = options.plain ? undefined : options.pathRefs;
    if (refs) {
      // 必须在属性清洗之前读 href:`main.rs:42` 这种会被当成未知协议直接删掉。
      purify.addHook('uponSanitizeElement', (node: any) => {
        let ref = null;
        if (node.nodeName === 'A') ref = refs.href(node.getAttribute('href') ?? '');
        else if (node.nodeName === 'CODE' && node.parentNode?.nodeName !== 'PRE') ref = refs.code(node.textContent ?? '');
        else return;
        if (!ref) return;
        node.setAttribute('data-path', ref.path);
        if (ref.line !== null) node.setAttribute('data-line', String(ref.line));
      });
    }
    purify.addHook('afterSanitizeAttributes', (node: any) => {
      if (node.tagName !== 'A') return;
      node.removeAttribute('href');
      node.removeAttribute('target');
      node.setAttribute('class', 'md-link');
    });
  }

  return (source) => {
    // 没有 DOM 时 DOMPurify 原样放行输入,宁可只显示文字。
    if (!purify.isSupported) return escapeHtml(source);
    install();
    return purify.sanitize(marked.parse(source, { async: false }) as string, SANITIZE);
  };
}
