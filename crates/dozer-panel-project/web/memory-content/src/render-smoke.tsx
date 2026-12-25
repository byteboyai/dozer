import assert from 'node:assert/strict';
import { render } from 'preact-render-to-string';
import { App } from './App.tsx';
import { applyEnvelope } from './protocol.ts';
import type { Payload } from './types.ts';

const payload: Payload = {
  id: 7,
  title: '<img src=x onerror=alert(1)>',
  meta: '待审',
  actions: [{ action: 'confirm', label: '确认', tone: 'primary' }],
  delete_confirm: null,
  notes: [],
  current: { category: 'project', description: 'd', body: '# 标题\n<script>alert(1)</script>\n**粗**' },
  revision: { category: 'project', description: 'd2', body: '新版', heading: '待审修订' },
  editing: null,
  history: ['刚刚 · claude · create'],
  labels: {
    current: '现文', history: '历史', category: '分类', description: '摘要',
    body: '正文', save: '保存', cancel: '取消',
  },
};

const html = render(<App payload={payload} />);
assert.ok(!html.includes('<script>'), '正文里的标签必须被转义');
assert.ok(!html.includes('<img'), '标题里的标签必须被转义');
assert.ok(html.includes('<strong>粗</strong>'));
assert.ok(html.includes('待审修订') && html.includes('现文'), '有修订时左右对照');

const editing = render(
  <App payload={{ ...payload, editing: { category: 'project', description: 'd', body: 'b', conflict: null, can_save: true } }} />,
);
assert.ok(editing.includes('保存') && editing.includes('class="editor"'));

const first = applyEnvelope(null, JSON.stringify({ protocol_version: 1, revision: 2, payload }));
assert.equal(first?.revision, 2);
assert.equal(applyEnvelope(first, JSON.stringify({ protocol_version: 1, revision: 1, payload })), first);
assert.equal(applyEnvelope(first, 'not json'), first);
console.log('memory-content smoke ok');
