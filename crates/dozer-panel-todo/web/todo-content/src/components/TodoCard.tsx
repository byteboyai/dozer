import { useEffect, useRef } from 'preact/hooks';
import type { TodoCard as Card } from '../types.ts';
import { statusLabel } from '../statusMeta.ts';
import { formatNumber } from '../segments.ts';
import { isCancel, isInlineCommit } from '../compose.ts';
import { MAX_TEXT_CHARS } from '../limits.ts';
import { t } from '../i18n.ts';
import { ChevronDown } from './ChevronDown.tsx';
import { cardPreview } from '../preview.ts';

export interface CardProps {
  item: Card;
  selected: boolean;
  draggable: boolean;
  dragging: boolean;
  editing: boolean;
  onSelect(): void;
  onCommitEdit(text: string): void;
  onCancelEdit(): void;
  onOpenCategory(anchor: DOMRect): void;
  onOpenCalendar(anchor: DOMRect): void;
  onOpenStatus(anchor: DOMRect): void;
  onSendToAgent(): void;
  onOpenDetail(): void;
  onPointerDown(e: PointerEvent): void;
}

const rectOf = (e: Event) => (e.currentTarget as HTMLElement).getBoundingClientRect();

export function TodoCard(p: CardProps) {
  const { item } = p;
  const done = item.state === 'done';
  const dateLabel = done ? item.completed_label ?? '-' : item.plan_date ?? '-';
  const taRef = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    if (p.editing && taRef.current) {
      const el = taRef.current;
      el.focus();
      el.setSelectionRange(el.value.length, el.value.length);
    }
  }, [p.editing]);

  return (
    <div
      class={`todo-card${done ? ' is-done' : ''}${p.selected ? ' is-selected' : ''}${p.dragging ? ' is-dragging' : ''}${p.draggable ? ' is-draggable' : ''}`}
      data-id={item.id}
      onPointerDown={(e) => {
        p.onSelect();
        p.onPointerDown(e as unknown as PointerEvent);
      }}
    >
      <div class="card-top">
        <span class="card-number">{formatNumber(p.item.id)}</span>
        <span class="spacer" />
        <button type="button" class="date-badge" onClick={(e) => p.onOpenCalendar(rectOf(e))}>
          <span aria-hidden="true">▦</span>
          <span>{dateLabel}</span>
        </button>
      </div>
      <div class="card-body">
        {p.editing ? (
          <textarea
            ref={taRef}
            class="edit-area"
            placeholder={t('card.text_placeholder', 'Task content...')}
            maxLength={MAX_TEXT_CHARS}
            defaultValue={item.text}
            rows={1}
            onKeyDown={(e) => {
              if (isInlineCommit(e)) {
                e.preventDefault();
                p.onCommitEdit((e.currentTarget as HTMLTextAreaElement).value);
              } else if (isCancel(e)) {
                e.preventDefault();
                p.onCancelEdit();
              }
            }}
            onBlur={(e) => p.onCommitEdit((e.currentTarget as HTMLTextAreaElement).value)}
          />
        ) : (
          <div class="card-text">
            {cardPreview(item.text)}
          </div>
        )}
      </div>
      <div class="card-bottom">
        {done ? null : (
          <button type="button" class="send-btn" onClick={() => p.onSendToAgent()}>
            {t('card.send_to_agent', 'Send to Agent')}
          </button>
        )}
        <span class="spacer" />
        <button type="button" class="chip" onClick={(e) => p.onOpenCategory(rectOf(e))}>
          <span>{item.category_name ?? t('category.uncategorized', 'Uncategorized')}</span>
          <ChevronDown />
        </button>
        <button
          type="button"
          class="status-btn"
          onClick={(e) => p.onOpenStatus(rectOf(e))}
        >
          <span>{statusLabel(item.state)}</span>
          <ChevronDown />
        </button>
        <button
          type="button"
          class="detail-btn"
          title={t('card.detail', 'Details')}
          aria-label={t('card.detail', 'Details')}
          onClick={() => p.onOpenDetail()}
        >
          ···
        </button>
      </div>
    </div>
  );
}
