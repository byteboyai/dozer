import './test-dom.ts';
import test from 'node:test';
import assert from 'node:assert/strict';
import { renderMarkdown } from './markdown.ts';

test('underscores inside identifiers stay literal', () => {
  const out = renderMarkdown('total_chars 和 max_text_chars 与 foo_bar_baz');
  assert.doesNotMatch(out, /<em>|<strong>/);
  assert.match(out, /total_chars 和 max_text_chars/);
});

test('inline code is not re-parsed', () => {
  assert.match(renderMarkdown('`**not bold**`'), /<code>\*\*not bold\*\*<\/code>/);
});

test('angle brackets never become tags', () => {
  const out = renderMarkdown('<img src=x onerror=alert(1)> 返回 Vec<u8>');
  assert.doesNotMatch(out, /<img/);
  assert.match(out, /&lt;img/);
  assert.match(out, /Vec&lt;u8&gt;/);
});

test('tables need a separator row', () => {
  assert.match(renderMarkdown('| A | B |\n| --- | --- |\n| 1 | 2 |'), /<table>/);
  assert.doesNotMatch(renderMarkdown('a | b'), /<table>/);
});
