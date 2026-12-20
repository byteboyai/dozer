import { test } from 'node:test';
import assert from 'node:assert/strict';
import { cardPreview, stripMarkdown } from './preview.ts';

test('plain text is unchanged', () => {
  assert.equal(stripMarkdown('修复登录页的 bug'), '修复登录页的 bug');
});

test('headings, emphasis and inline code lose their marks', () => {
  assert.equal(stripMarkdown('# 标题\n**加粗** 和 *斜体* 与 `code`'), '标题 加粗 和 斜体 与 code');
  assert.equal(stripMarkdown('~~删除~~ __粗__ _斜_'), '删除 粗 斜');
});

test('links and images keep only their text', () => {
  assert.equal(stripMarkdown('见 [文档](https://a.b/c) 和 ![图](x.png)'), '见 文档 和 图');
});

test('list markers, task boxes, quotes and rules disappear', () => {
  assert.equal(stripMarkdown('- [ ] 第一项\n- [x] 第二项\n1. 三\n> 引用\n---\n结尾'), '第一项 第二项 三 引用 结尾');
});

test('fenced code keeps the code but not the fences', () => {
  assert.equal(stripMarkdown('前\n```rust\nlet a = 1;\n```\n后'), '前 let a = 1; 后');
});

test('html tags and table pipes are removed', () => {
  assert.equal(stripMarkdown('<b>粗</b> a | b\n---|---\n1 | 2'), '粗 a b 1 2');
});

test('snake_case words and arithmetic stars survive', () => {
  assert.equal(stripMarkdown('call my_func_name and 2*3*4'), 'call my_func_name and 2*3*4');
});

test('long text is cut to 100 characters with an ellipsis, counted after stripping', () => {
  const long = '字'.repeat(150);
  assert.equal(cardPreview(long), '字'.repeat(100) + '…');
  assert.equal(cardPreview('字'.repeat(100)), '字'.repeat(100));
  assert.equal(cardPreview('**' + '字'.repeat(100) + '**'), '字'.repeat(100));
});

test('truncation counts code points, not UTF-16 units', () => {
  assert.equal(cardPreview('😀'.repeat(101)), '😀'.repeat(100) + '…');
});
