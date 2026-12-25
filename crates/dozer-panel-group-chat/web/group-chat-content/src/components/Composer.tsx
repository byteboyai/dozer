import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import { fitHeight } from '../../../../../dozer-app/web/shared/autogrow.ts';
import type { Member } from '../types.ts';
import { send } from '../ipc.ts';
import { t } from '../i18n.ts';
import { cancelEvent } from '../events.ts';
import {
  applyMention, filterMembers, mentionContext, mentionMenuOpen, nextDismissed,
} from '../handle.ts';
import { MemberBar } from './MemberBar.tsx';
import { Chevron } from './Chevron.tsx';
import { loadCollapsed, saveCollapsed } from '../composerCollapsed.ts';

export function Composer({
  groupId, members, turnTaking, running, hint, height, draftOf, onDraft, onAddMember, onEditMember,
}: {
  groupId: number;
  members: Member[];
  turnTaking: boolean;
  running: boolean;
  hint: string | null;
  /** 输入框高度(px),与 Todo 新增任务框共用同一个值 */
  height: number;
  draftOf: (groupId: number) => string;
  onDraft: (groupId: number, text: string) => void;
  onAddMember: () => void;
  onEditMember: (m: Member) => void;
}) {
  const [text, setText] = useState(draftOf(groupId));
  const [caret, setCaret] = useState(0);
  const [pick, setPick] = useState(0);
  // 用户在哪个 `@`(下标)上按过 Esc;见 `mentionMenuOpen`。
  const [dismissed, setDismissed] = useState<number | null>(null);
  const area = useRef<HTMLTextAreaElement>(null);
  const [collapsed, setCollapsed] = useState(() => loadCollapsed());
  // 只在用户点窄栏展开时聚焦输入框;首次渲染、切群不抢焦点。
  const focusOnExpand = useRef(false);
  useEffect(() => {
    if (!collapsed && focusOnExpand.current) {
      focusOnExpand.current = false;
      area.current?.focus();
    }
  }, [collapsed]);
  const toggle = (v: boolean) => {
    setCollapsed(v);
    saveCollapsed(v);
  };

  // 切群:载入该群草稿。
  useEffect(() => { setText(draftOf(groupId)); setPick(0); }, [groupId]);

  const ctx = mentionContext(text, caret);
  const ctxStart = ctx ? ctx.start : -1;
  // 光标离开提及后忘掉"已关闭"标记。
  useEffect(() => {
    setDismissed((d) => nextDismissed(ctx, d));
  }, [ctxStart]);
  const options = ctx && mentionMenuOpen(ctx, dismissed) ? filterMembers(members, ctx.query) : [];
  const menuOpen = options.length > 0;

  const update = (next: string, c: number) => {
    setText(next);
    setCaret(c);
    onDraft(groupId, next);
    setPick(0);
  };

  const choose = (handle: string) => {
    if (!ctx) return;
    const r = applyMention(text, ctx, caret, handle);
    update(r.text, r.caret);
    queueMicrotask(() => area.current?.setSelectionRange(r.caret, r.caret));
  };

  // 点成员按钮:在光标处插入 `@成员名`,前后补空格,焦点回到文本框。
  const insertMember = (m: Member) => {
    const el = area.current;
    const start = el?.selectionStart ?? text.length;
    const end = el?.selectionEnd ?? start;
    const before = text.slice(0, start);
    const after = text.slice(end);
    const padBefore = before !== '' && !/\s$/.test(before) ? ' ' : '';
    const padAfter = /^\s/.test(after) ? '' : ' ';
    const inserted = `${padBefore}@${m.handle}${padAfter}`;
    const next = before + inserted + after;
    const c = before.length + inserted.length;
    update(next, c);
    queueMicrotask(() => {
      const node = area.current;
      if (!node) return;
      node.focus();
      node.setSelectionRange(c, c);
    });
  };

  const submit = () => {
    const t = text.trim();
    if (t === '') return;
    send({ kind: 'post', group_id: groupId, text: t });
    update('', 0);
  };

  const onKeyDown = (e: KeyboardEvent) => {
    // Review Focus 2:中文输入法组词时 Enter 是确认候选词,不是发送。
    if (e.isComposing || e.keyCode === 229) return;
    if (menuOpen) {
      if (e.key === 'ArrowDown') { e.preventDefault(); setPick((p) => (p + 1) % options.length); return; }
      if (e.key === 'ArrowUp') { e.preventDefault(); setPick((p) => (p - 1 + options.length) % options.length); return; }
      if (e.key === 'Enter' || e.key === 'Tab') { e.preventDefault(); choose(options[pick].handle); return; }
      if (e.key === 'Escape') { e.preventDefault(); if (ctx) setDismissed(ctx.start); return; }
    }
    if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); submit(); }
  };

  useLayoutEffect(() => {
    if (area.current) fitHeight(area.current, height);
  }, [text, height, collapsed]);

  if (collapsed) {
    return (
      <button
        type="button"
        class="gc-bar"
        onClick={() => {
          focusOnExpand.current = true;
          toggle(false);
        }}
      >
        <span>＋ {t('composer.expand', 'Type a message')}</span>
        {text.trim() !== '' && <span class="gc-bar-draft">{t('composer.draft', 'Unsent draft')}</span>}
        <span class="spacer" />
        <Chevron up />
      </button>
    );
  }

  return (
    <div class="gc-composer">
      <div class="gc-add-head">
        <button type="button" class="gc-collapse" aria-label={t('composer.collapse', 'Collapse')}
          title={t('composer.collapse', 'Collapse')} onClick={() => toggle(true)}>
          <Chevron />
        </button>
      </div>
      {hint && <div class="gc-hint">{hint}</div>}
      {menuOpen && (
        <div class="gc-mention-menu" role="listbox">
          {options.map((m, i) => (
            <button
              class={`gc-mention-item${i === pick ? ' is-picked' : ''}`}
              style={{ '--accent': m.agent_color }}
              key={m.id}
              onMouseDown={(e) => { e.preventDefault(); choose(m.handle); }}
            >
              @{m.handle}<span class="gc-chip-agent">{m.agent_label}</span>
            </button>
          ))}
        </div>
      )}
      <div class="gc-field">
        <textarea
          ref={area}
          class="gc-input"
          rows={2}
          style={{ height: `${height}px` }}
          value={text}
          placeholder={turnTaking
            ? t(
              'composer.placeholder_turn_taking',
              'Type a message; all members take turns (use @ to call only named members); Enter to send, Shift+Enter for a new line',
            )
            : t(
              'composer.placeholder',
              'Type a message; use @ to call on members; Enter to send, Shift+Enter for a new line',
            )}
          onInput={(e) => {
            const el = e.currentTarget;
            update(el.value, el.selectionStart ?? el.value.length);
          }}
          onClick={(e) => setCaret(e.currentTarget.selectionStart ?? 0)}
          onKeyUp={(e) => setCaret(e.currentTarget.selectionStart ?? 0)}
          onKeyDown={onKeyDown}
        />
        <div class="gc-options">
          <MemberBar
            members={members}
            turnTaking={turnTaking}
            onAdd={onAddMember}
            onEdit={onEditMember}
            onInsert={insertMember}
            onToggleTurnTaking={(enabled) =>
              send({ kind: 'set_turn_taking', group_id: groupId, enabled })
            }
          />
          <div class="gc-composer-actions">
            {running && (
              <button class="gc-stop" onClick={() => send(cancelEvent(groupId, 'round'))}>
                {t('composer.stop_round', 'Stop this round')}
              </button>
            )}
            <button
              class="gc-send"
              disabled={text.trim() === ''}
              onClick={submit}
              aria-label={t('composer.send', 'Send')}
              title={t('composer.send', 'Send')}
            >↑</button>
          </div>
        </div>
      </div>
    </div>
  );
}
