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
  fillCount,
  lineWindow,
  linkGroups,
  type DetailLabels,
  type DetailLinks,
  type RequirementBlock,
  hasRelatedWork,
  verdictMark,
  type DetailPayload,
  type LinkedCommit,
  isDisputed,
  type DetailFilePayload,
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
// 查看文件前任务正文的滚动位置,返回任务时恢复。
let taskScrollTop = 0;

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

// 弹窗内文件最多渲染多少行。
const MAX_ROWS = 5000;
// 当前任务正文里已经请宿主核对过的路径(换任务/改正文后重新核对)。
let checkedKey = '';
let dirty = false;

function setDirty(next: boolean): void {
  if (dirty === next) return;
  dirty = next;
  post({ kind: 'edit_dirty', dirty });
}

function showView(): void {
  if (!payload) return;
  mode = 'view';
  destroyEditor();
  setDirty(false);
  // 先记下任务正文的滚动位置,再拆 DOM。
  const current = app.querySelector<HTMLElement>('.task');
  if (current) taskScrollTop = current.scrollTop;
  app.replaceChildren();
  if (payload.file) {
    showFileView(payload.file);
    return;
  }
  const view = document.createElement('div');
  view.className = 'md task';
  view.innerHTML = renderMarkdown(payload.text);
  if (payload.note) view.prepend(noteBlock(payload.note, payload.noteBlocked));
  markPaths(view);
  if (payload.links?.requirement_reviews?.length) {
    view.append(requirementsBlock(payload.links.requirement_reviews, payload.labels));
  }
  if (payload.links && hasRelatedWork(payload.links)) view.append(linksBlock(payload.links, payload.labels));
  view.addEventListener('dblclick', () => startEdit());
  view.addEventListener('click', onPathClick);
  app.appendChild(view);
  view.scrollTop = taskScrollTop;
  requestPathCheck(view);
}

/** 说明块:与正文同一套安全渲染;它不是正文,双击不进编辑。 */
function noteBlock(note: string, blocked: boolean): HTMLElement {
  const block = document.createElement('div');
  block.className = blocked ? 'note blocked' : 'note';
  block.innerHTML = renderMarkdown(note);
  block.addEventListener('dblclick', (e) => e.stopPropagation());
  return block;
}

/** 提交行,带复核结论时下面多一行理由。 */
function commitRows(commits: LinkedCommit[], links: DetailLinks, labels: DetailLabels): HTMLElement[] {
  return commits.flatMap((commit) => {
    const row = document.createElement(links.commits_static ? 'div' : 'button');
    if (row instanceof HTMLButtonElement) row.type = 'button';
    row.className = 'link-row commit';
    row.append(textEl('span', commit.short, 'link-key'));
    row.append(textEl('span', commit.summary, 'link-main'));
    row.append(textEl('span', fillCount(labels.linksFiles, commit.files), 'link-meta'));
    if (!links.commits_static) {
      row.addEventListener('click', () => post({ kind: 'open_commit', sha: commit.sha }));
    }
    const review = commit.review;
    if (!review) return [row];
    const note = document.createElement('div');
    note.className = 'link-review';
    const who = review.self_review ? `${review.agent}（${labels.linksSelfReview}）` : review.agent;
    note.append(textEl('span', who, 'link-meta'));
    note.append(textEl('span', review.reason));
    if (isDisputed(links, commit)) note.append(textEl('div', labels.linksDisputed, 'link-disputed'));
    return [row, note];
  });
}

/** 要求复核区:每份一段。要点和依据来自 agent,全部按文本节点写入。 */
function requirementsBlock(reviews: RequirementBlock[], labels: DetailLabels): HTMLElement {
  const block = document.createElement('section');
  block.className = 'links requirements';
  block.addEventListener('dblclick', (e) => e.stopPropagation());
  block.append(textEl('h3', labels.requirementsTitle));
  for (const review of reviews) {
    const head = document.createElement('h4');
    const who = review.self_review ? labels.linksSelfReview : labels.requirementsOther;
    head.append(textEl('span', `${who} · ${review.agent} · ${formatWhen(review.created_ms)}`));
    if (review.new_changes) head.append(textEl('span', labels.requirementsNewChanges, 'requirement-stale'));
    if (review.text_changed) head.append(textEl('span', labels.requirementsTextChanged, 'requirement-stale'));
    block.append(head);
    for (const item of review.items) {
      const row = document.createElement('div');
      row.className = `requirement ${item.verdict}`;
      row.append(textEl('span', verdictMark(item.verdict), 'requirement-mark'));
      const body = document.createElement('div');
      body.append(textEl('div', item.requirement));
      body.append(textEl('div', item.reason, 'link-meta'));
      row.append(body);
      block.append(row);
    }
  }
  return block;
}

/** 关联区:会话、提交、未提交改动。全部按文本节点写入(提交说明不可信)。 */
function linksBlock(links: DetailLinks, labels: DetailLabels): HTMLElement {
  const block = document.createElement('section');
  block.className = 'links';
  block.addEventListener('dblclick', (e) => e.stopPropagation());
  block.append(textEl('h3', labels.links));

  for (const session of links.sessions) {
    const row = document.createElement('div');
    row.className = 'link-row';
    const ended = session.ended_ms === null ? labels.linksRunning : formatWhen(session.ended_ms);
    row.append(textEl('span', session.agent, 'link-key'));
    row.append(textEl('span', `${formatWhen(session.started_ms)} – ${ended}`, 'link-main'));
    const conversation_id = session.conversation_id;
    if (conversation_id) {
      const open = textEl('button', labels.linksOpen) as HTMLButtonElement;
      open.type = 'button';
      open.addEventListener('click', () => post({ kind: 'open_session', conversation_id, agent: session.agent }));
      row.append(open);
    }
    block.append(row);
  }

  for (const group of linkGroups(links, labels)) {
    block.append(textEl('h4', group.title));
    block.append(...commitRows(group.commits, links, labels));
  }

  // 复核认为无关的:收起,可展开,不删除。
  if (links.rejected.length > 0) {
    const folded = document.createElement('details');
    folded.append(textEl('summary', fillCount(labels.linksRejected, links.rejected.length), 'link-meta'));
    folded.append(...commitRows(links.rejected, links, labels));
    block.append(folded);
  }

  if (links.uncommitted) {
    block.append(textEl('div', fillCount(labels.linksUncommitted, links.uncommitted), 'link-meta'));
  }
  if (links.error) block.append(textEl('div', links.error, 'link-meta'));
  return block;
}

function textEl(tag: string, text: string, className?: string): HTMLElement {
  const el = document.createElement(tag);
  el.textContent = text;
  if (className) el.className = className;
  return el;
}

function formatWhen(ms: number): string {
  const d = new Date(ms);
  const two = (n: number) => String(n).padStart(2, '0');
  return `${two(d.getMonth() + 1)}-${two(d.getDate())} ${two(d.getHours())}:${two(d.getMinutes())}`;
}

/** 宿主确认存在的路径才显示为可点。 */
function markPaths(view: HTMLElement): void {
  const known = new Set(payload?.paths ?? []);
  view.querySelectorAll<HTMLElement>('[data-path]').forEach((el) => {
    el.classList.toggle('md-path', known.has(el.getAttribute('data-path') ?? ''));
  });
}

function requestPathCheck(view: HTMLElement): void {
  const paths = [...new Set([...view.querySelectorAll('[data-path]')].map((el) => el.getAttribute('data-path') ?? ''))];
  const key = `${payload?.id}\n${paths.join('\n')}`;
  if (key === checkedKey) return;
  checkedKey = key;
  if (paths.length > 0) post({ kind: 'check_paths', paths });
}

function onPathClick(e: MouseEvent): void {
  if (mode !== 'view') return;
  const el = (e.target as Element | null)?.closest<HTMLElement>('.md-path');
  const path = el?.getAttribute('data-path');
  if (!el || !path) return;
  const line = Number(el.getAttribute('data-line')) || null;
  post({ kind: 'open_file', path, line });
}

function showFileView(file: DetailFilePayload): void {
  const wrap = document.createElement('div');
  wrap.className = 'file-view';

  const bar = document.createElement('div');
  bar.className = 'file-bar';
  const pathEl = document.createElement('span');
  pathEl.className = 'file-path';
  pathEl.textContent = file.rel_path;
  const back = document.createElement('button');
  back.type = 'button';
  back.textContent = payload?.labels.back ?? 'Back';
  back.addEventListener('click', () => post({ kind: 'close_file' }));
  const openBtn = document.createElement('button');
  openBtn.type = 'button';
  openBtn.className = 'primary';
  openBtn.textContent = payload?.labels.openInPreview ?? 'Open in preview';
  openBtn.addEventListener('click', () => post({ kind: 'open_in_preview' }));
  bar.append(pathEl, back);
  // 找不到的文件没有可在预览面板打开的东西。
  if (file.text !== null || file.kind === 'unsupported') bar.append(openBtn);

  wrap.append(bar);
  let hitRow: HTMLElement | null = null;
  if (file.notice) {
    const notice = document.createElement('div');
    notice.className = 'file-notice';
    notice.textContent = file.notice;
    wrap.append(notice);
  } else if (file.text !== null) {
    const body = document.createElement('div');
    body.className = file.kind === 'markdown' ? 'md' : 'file-body';
    if (file.kind === 'markdown') {
      body.innerHTML = renderMarkdown(file.text);
    } else {
      const lines = file.text.split('\n');
      const [start, end] = lineWindow(lines.length, file.line, MAX_ROWS);
      for (let i = start; i < end; i += 1) {
        const row = document.createElement('div');
        row.className = 'file-row';
        const ln = document.createElement('span');
        ln.className = 'ln';
        ln.textContent = String(i + 1);
        const code = document.createElement('span');
        code.textContent = lines[i] ?? '';
        row.append(ln, code);
        if (i + 1 === file.line) {
          row.classList.add('hit');
          hitRow = row;
        }
        body.appendChild(row);
      }
      if (end - start < lines.length) {
        const more = document.createElement('div');
        more.className = 'file-notice';
        more.textContent = payload?.labels.truncated ?? '';
        wrap.append(more);
      }
    }
    wrap.append(body);
  }
  app.appendChild(wrap);
  // 元素进了文档才滚得动。
  hitRow?.scrollIntoView({ block: 'center' });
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
        EditorView.updateListener.of((u) => {
          if (u.docChanged) setDirty(u.state.doc.toString() !== current.text);
        }),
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
  if (previous && previous.id !== next.id) {
    // 换了任务:滚动回顶部,旧正文不再参与记忆滚动位置。
    taskScrollTop = 0;
    checkedKey = '';
    app.replaceChildren();
  }
  showView();
}

// 查看文件时:Esc 先返回任务,再按一次才关弹窗;编辑态 Esc 由编辑器取消。
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Escape' || mode !== 'view') return;
  if (payload?.file) {
    e.preventDefault();
    post({ kind: 'close_file' });
  } else {
    e.preventDefault();
    post({ kind: 'close' });
  }
});

window.__dozerDetail = {
  set(json: string) {
    try {
      setPayload(JSON.parse(json) as DetailPayload);
    } catch (e) {
      console.error('bad detail payload', e);
    }
  },
};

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
