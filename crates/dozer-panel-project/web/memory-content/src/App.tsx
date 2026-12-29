import { useEffect, useRef, useState } from 'preact/hooks';
import { createEditor, type Editor } from './editor.ts';
import { send } from './ipc.ts';
import { renderMarkdown } from './markdown.ts';
import type { Payload, Version } from './types.ts';

const DRAFT_DEBOUNCE_MS = 150;

function VersionView({ version, heading }: { version: Version; heading?: string }) {
  return (
    <section class="version">
      {heading ? <h3>{heading}</h3> : null}
      <div class="sub">
        [{version.category}] {version.description}
      </div>
      <div class="md" dangerouslySetInnerHTML={{ __html: renderMarkdown(version.body) }} />
    </section>
  );
}

function Versions({ payload }: { payload: Payload }) {
  const { current, revision, labels } = payload;
  if (!revision) return <VersionView version={current} />;
  return (
    <div class="compare">
      <VersionView version={current} heading={labels.current} />
      <VersionView version={revision} heading={revision.heading} />
    </div>
  );
}

/**
 * 编辑表单。草稿以页面为准:挂载时用宿主的值初始化,之后只往外发,不接收回写
 * ——否则防抖期间到达的旧回声会冲掉刚敲的字。换条目靠外层 `key` 重新挂载。
 */
function EditForm({ payload }: { payload: Payload }) {
  const editing = payload.editing!;
  const id = payload.id;
  const [category, setCategory] = useState(editing.category);
  const [description, setDescription] = useState(editing.description);
  const fields = useRef({ category: editing.category, description: editing.description });
  const host = useRef<HTMLDivElement>(null);
  const editor = useRef<Editor | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const canSave = useRef(editing.can_save);
  canSave.current = editing.can_save;

  const draft = () => ({
    id,
    category: fields.current.category,
    description: fields.current.description,
    body: editor.current?.text() ?? editing.body,
  });
  const flush = () => {
    if (timer.current === undefined) return;
    window.clearTimeout(timer.current);
    timer.current = undefined;
    send({ kind: 'draft', ...draft() });
  };
  const changed = () => {
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      timer.current = undefined;
      send({ kind: 'draft', ...draft() });
    }, DRAFT_DEBOUNCE_MS);
  };
  const submit = (kind: 'save' | 'overwrite') => {
    if (!canSave.current) return;
    window.clearTimeout(timer.current);
    timer.current = undefined;
    send({ kind, ...draft() });
  };

  useEffect(() => {
    editor.current = createEditor(host.current!, editing.body, changed, () => submit('save'));
    // 焦点离开页面(切页签、点菜单、退出)前把最后几个字交给宿主。
    window.addEventListener('blur', flush);
    return () => {
      window.removeEventListener('blur', flush);
      flush();
      editor.current?.destroy();
    };
  }, []);

  return (
    <div
      class="edit"
      onKeyDown={(e) => {
        if ((e.metaKey || e.ctrlKey) && e.key === 's') {
          e.preventDefault();
          if (!(e.target as HTMLElement).closest('.cm-editor')) submit('save');
        }
      }}
    >
      <label>
        {payload.labels.category}
        <input
          value={category}
          onInput={(e) => {
            fields.current.category = e.currentTarget.value;
            setCategory(e.currentTarget.value);
            changed();
          }}
        />
      </label>
      <label>
        {payload.labels.description}
        <input
          value={description}
          onInput={(e) => {
            fields.current.description = e.currentTarget.value;
            setDescription(e.currentTarget.value);
            changed();
          }}
        />
      </label>
      <div class="field">{payload.labels.body}</div>
      <div class="editor" ref={host} />
      <div class="actions">
        {editing.can_save ? (
          <button type="button" class="primary" onClick={() => submit('save')}>
            {payload.labels.save}
          </button>
        ) : null}
        <button
          type="button"
          onClick={() => {
            window.clearTimeout(timer.current);
            timer.current = undefined;
            send({ kind: 'edit_cancel', id });
          }}
        >
          {payload.labels.cancel}
        </button>
      </div>
      {editing.conflict ? (
        <div class="conflict">
          <p class="note warn">{editing.conflict.text}</p>
          {editing.conflict.overwrite ? (
            <button type="button" class="primary" onClick={() => submit('overwrite')}>
              {editing.conflict.overwrite}
            </button>
          ) : null}
          <Versions payload={payload} />
        </div>
      ) : null}
    </div>
  );
}

export function App({ payload }: { payload: Payload }) {
  const { id, editing, delete_confirm: confirm } = payload;
  return (
    <div class="root">
      <div class="head">
        <div class="actions">
          {payload.actions.map((a) => (
            <button
              key={a.action}
              type="button"
              class={a.tone}
              onClick={() => send({ kind: 'action', id, action: a.action })}
            >
              {a.label}
            </button>
          ))}
        </div>
        {confirm ? (
          <div class="confirm">
            <p>{confirm.text}</p>
            {confirm.hint ? <p>{confirm.hint}</p> : null}
            <div class="actions">
              <button type="button" class="danger" onClick={() => send({ kind: 'delete_confirm', id })}>
                {confirm.confirm}
              </button>
              <button type="button" onClick={() => send({ kind: 'delete_cancel', id })}>
                {confirm.cancel}
              </button>
            </div>
          </div>
        ) : null}
      </div>
      <div class="scroll" key={id}>
        <h1>{payload.title}</h1>
        {editing ? null : <div class="sub">{payload.meta}</div>}
        {payload.notes.map((n) => (
          <p class={`note ${n.tone}`} key={n.text}>
            {n.text}
          </p>
        ))}
        {editing ? <EditForm key={id} payload={payload} /> : <Versions payload={payload} />}
        <h2>{payload.labels.history}</h2>
        {payload.history.map((line, index) => (
          <div class="sub" key={index}>
            {line}
          </div>
        ))}
      </div>
    </div>
  );
}
