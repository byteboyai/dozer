import { defaultKeymap, history, historyKeymap, indentWithTab } from '@codemirror/commands';
import { markdown } from '@codemirror/lang-markdown';
import { HighlightStyle, syntaxHighlighting } from '@codemirror/language';
import { EditorState } from '@codemirror/state';
import { EditorView, keymap } from '@codemirror/view';
import { tags } from '@lezer/highlight';

const highlight = HighlightStyle.define([
  { tag: tags.heading, color: 'var(--gold)', fontWeight: '700' },
  { tag: [tags.link, tags.url], color: 'var(--cyan)' },
  { tag: tags.monospace, color: 'var(--green)' },
  { tag: tags.strong, fontWeight: '700' },
  { tag: tags.emphasis, fontStyle: 'italic' },
]);

export interface Editor {
  text(): string;
  destroy(): void;
}

/** 记忆正文编辑器。内容以编辑器为准,宿主不回写(见 `App.tsx`)。 */
export function createEditor(
  parent: HTMLElement,
  doc: string,
  onChange: () => void,
  onSave: () => void,
): Editor {
  const view = new EditorView({
    parent,
    state: EditorState.create({
      doc,
      extensions: [
        history(),
        keymap.of([
          { key: 'Mod-s', preventDefault: true, run: () => (onSave(), true) },
          indentWithTab,
          ...historyKeymap,
          ...defaultKeymap,
        ]),
        markdown(),
        syntaxHighlighting(highlight),
        EditorView.lineWrapping,
        EditorView.updateListener.of((u) => {
          if (u.docChanged) onChange();
        }),
      ],
    }),
  });
  view.focus();
  return { text: () => view.state.doc.toString(), destroy: () => view.destroy() };
}
