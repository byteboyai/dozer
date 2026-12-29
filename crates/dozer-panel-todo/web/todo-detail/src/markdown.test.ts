import './test-dom.ts';
import test from 'node:test';
import assert from 'node:assert/strict';
import { Marked } from 'marked';
import DOMPurify from 'dompurify';
// @ts-ignore jsdom 只在测试里用,不装类型包。
import { JSDOM } from 'jsdom';
import { createMarkdownRenderer } from '../../../../dozer-ui/web/sanitized-markdown.ts';
import { renderMarkdown as page } from './markdown.ts';

const plain = createMarkdownRenderer(
  { marked: new Marked(), purify: DOMPurify(new JSDOM('').window) },
  { breaks: true, plain: true },
);

test('no href, no script, in either mode', () => {
  for (const render of [page, plain]) {
    const out = render('[x](javascript:alert(1)) <script>alert(1)</script> "><svg onload=alert(1)>');
    assert.doesNotMatch(out, /href="|<script|<svg/i);
  }
});

test('plain keeps angle brackets visible', () => {
  assert.match(plain('返回 Vec<u8> 和 Option<T>'), /Vec&lt;u8&gt; 和 Option&lt;T&gt;/);
});

test('plain shows link urls and literal images', () => {
  assert.match(plain('[文档](https://a.example/x)'), /文档 \(https:\/\/a\.example\/x\)/);
  assert.equal(plain('https://a.example/y').match(/a\.example/g)?.length, 1);
  assert.match(plain('![图](https://a.example/p.png)'), /!\[图\]\(https:\/\/a\.example\/p\.png\)/);
  assert.doesNotMatch(plain('<img src=x onerror=alert(1)>'), /<img/i);
});

test('breaks only in plain mode', () => {
  assert.match(plain('甲\n乙'), /甲<br>\s*乙/);
  assert.doesNotMatch(page('甲\n乙'), /<br>/);
});

test('page mode marks local paths', () => {
  assert.match(page('看 `src/main.rs:42`'), /data-path="src\/main\.rs"[^>]*data-line="42"/);
});

test('cjk emphasis next to punctuation', () => {
  assert.match(plain('这是**重点**然后'), /<strong>重点<\/strong>/);
  console.log(plain('这是**重点。**然后'));
});
