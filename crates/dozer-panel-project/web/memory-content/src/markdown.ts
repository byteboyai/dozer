import { h, type VNode } from 'preact';
import { renderBlocks } from '../../../../dozer-ui/web/markdown.ts';

// 渲染规则在 `dozer-ui/web/markdown.ts`,会话页与记忆页共用。
export { escapeHtml, renderInlineMarkdown } from '../../../../dozer-ui/web/markdown.ts';

export function renderMarkdown(text: string): VNode[] {
  return renderBlocks<VNode>(text, h as never);
}
