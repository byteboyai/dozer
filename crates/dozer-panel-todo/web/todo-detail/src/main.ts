import { EditorState } from '@codemirror/state';
import { EditorView, drawSelection, keymap } from '@codemirror/view';
import { defaultKeymap, history, historyKeymap } from '@codemirror/commands';
import { markdown } from '@codemirror/lang-markdown';
// 与文件预览里的 CodeMirror 编辑器同一套 ByteBoy2077 主题(构建时把 @codemirror/* 别名到本包,
// 避免两份 @codemirror/state 并存)。
import { themeFor } from '../../../../dozer-app/web/editor/src/themes.ts';
import { renderMarkdown } from './markdown.ts';
import {
  checkEdit,
  cursorName,
  encodeCursor,
  encodeEvent,
  type DetailPayload,
  type OutEvent,
} from './protocol.ts';

declare global {
  interface Window {
    ipc?: { postMessage(body: string): void };
    __dozerDetail?: { set(json: string): void };
  }
}

const app = document.getElementById('app')!;
let payload: DetailPayload | null = null;
let mode: 'view' | 'edit' = 'view';
let editor: EditorView | null = null;

function post(event: OutEvent): void {
  window.ipc?.postMessage(encodeEvent(event));
}

function applyColors(p: DetailPayload): void {
  const root = document.documentElement;
  for (const [name, value] of Object.entries(p.colors)) root.style.setProperty(`--${name}`, value);
  root.dataset.theme = p.scheme;
}

function destroyEditor(): void {
  editor?.destroy();
  editor = null;
}

function showView(): void {
  if (!payload) return;
  mode = 'view';
  destroyEditor();
  app.replaceChildren();
  const view = document.createElement('div');
  view.className = 'md';
  view.innerHTML = renderMarkdown(payload.text);
  view.addEventListener('dblclick', () => startEdit());
  app.appendChild(view);
}

function startEdit(): void {
  if (!payload || mode === 'edit') return;
  mode = 'edit';
  const current = payload;
  app.replaceChildren();
  const host = document.createElement('div');
  host.className = 'editor';
  const bar = document.createElement('div');
  bar.className = 'bar';
  const msg = document.createElement('span');
  msg.className = 'msg';
  msg.textContent = current.labels.hint;
  const cancel = document.createElement('button');
  cancel.type = 'button';
  cancel.textContent = current.labels.cancel;
  const save = document.createElement('button');
  save.type = 'button';
  save.className = 'primary';
  save.textContent = current.labels.save;
  bar.append(msg, cancel, save);
  app.append(host, bar);

  const doSave = (): boolean => {
    const draft = editor?.state.doc.toString() ?? '';
    const result = checkEdit(draft, current.text, current.maxChars);
    if (!result.ok) {
      if (result.reason === 'unchanged') {
        showView();
        return true;
      }
      msg.className = 'msg err';
      msg.textContent = result.reason === 'empty' ? current.labels.empty : current.labels.tooLong;
      return true;
    }
    payload = { ...current, text: result.text };
    post({ kind: 'edit_text', id: current.id, text: result.text });
    showView();
    return true;
  };
  const doCancel = (): boolean => {
    showView();
    return true;
  };
  cancel.addEventListener('click', doCancel);
  save.addEventListener('click', doSave);

  editor = new EditorView({
    parent: host,
    state: EditorState.create({
      doc: current.text,
      extensions: [
        history(),
        drawSelection(),
        markdown(),
        EditorView.lineWrapping,
        ...themeFor(current.scheme),
        keymap.of([
          { key: 'Mod-Enter', run: doSave },
          { key: 'Escape', run: doCancel },
          ...defaultKeymap,
          ...historyKeymap,
        ]),
      ],
    }),
  });
  editor.focus();
}

function setPayload(next: DetailPayload): void {
  const previous = payload;
  payload = next;
  applyColors(next);
  if (mode === 'edit' && previous && previous.id === next.id) {
    // 编辑中:不覆盖用户正在改的内容;只更新基准文本(保存时用来判断“没改动”)。
    return;
  }
  showView();
}

window.__dozerDetail = {
  set(json: string) {
    try {
      setPayload(JSON.parse(json) as DetailPayload);
    } catch (e) {
      console.error('bad detail payload', e);
    }
  },
};

// 查看模式下 Esc 关闭整个弹窗(编辑模式的 Esc 由编辑器取消编辑)。
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape' && mode === 'view') {
    e.preventDefault();
    post({ kind: 'close' });
  }
});

// 页面想要的鼠标光标:窗口级 cursor rect 会盖掉 WebKit 自己设的,所以报给宿主去设。
let lastCursor = '';
let sentAt = 0;
function reportCursor(name: string): void {
  const now = Date.now();
  if (name === lastCursor && now - sentAt < 150) return;
  lastCursor = name;
  sentAt = now;
  window.ipc?.postMessage(encodeCursor(name));
}
document.addEventListener(
  'pointermove',
  (e) => {
    const el = e.target as Element | null;
    if (!el || !el.closest) return reportCursor(cursorName('other'));
    if (el.closest('button')) return reportCursor(cursorName('button'));
    if (el.closest('.md, .cm-content')) return reportCursor(cursorName('text'));
    reportCursor(cursorName('other'));
  },
  true,
);
document.documentElement.addEventListener('pointerleave', () => {
  lastCursor = '';
  reportCursor('default');
});

post({ kind: 'ready' });
