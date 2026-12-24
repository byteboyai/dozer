import { useEffect, useRef } from 'preact/hooks';
import type { TodoCard as Card } from '../types.ts';
import { statusChoiceState, statusLabel } from '../statusMeta.ts';
import { formatNumber } from '../segments.ts';
import { isCancel, isInlineCommit } from '../compose.ts';
import { MAX_TEXT_CHARS } from '../limits.ts';
import { t } from '../i18n.ts';
import { ChevronDown } from './ChevronDown.tsx';
import { cardPreview } from '../preview.ts';
import { displayPlanDate } from '../calendar.ts';

export interface CardProps {
  item: Card;
  /** 当前年份:今年计划日期只显示月日,其他年份显示完整日期。 */
  todayYear: number;
  selected: boolean;
  draggable: boolean;
  /** 看板里列就是状态,卡片上不再显示状态按钮 */
  hideStatus?: boolean;
  dragging: boolean;
  /** 本次刷新新出现的任务:短暂播放一次新增动效(不抢焦点/不改选中)。 */
  fresh?: boolean;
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
  // 看板里没有状态按钮,受阻要在卡片上另外标出来。
  const blockedMark = p.hideStatus === true && item.state === 'blocked';
  const dateLabel = done ? item.completed_label ?? '-' : displayPlanDate(item.plan_date, p.todayYear);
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
      class={`todo-card${done ? ' is-done' : ''}${p.selected ? ' is-selected' : ''}${p.dragging ? ' is-dragging' : ''}${p.draggable ? ' is-draggable' : ''}${p.fresh ? ' is-fresh' : ''}${blockedMark ? ' is-blocked' : ''}`}
      data-id={item.id}
      onPointerDown={(e) => {
        p.onSelect();
        p.onPointerDown(e as unknown as PointerEvent);
      }}
    >
      <div class="card-top">
        <span class="card-number">{formatNumber(p.item.id)}</span>
        {blockedMark ? <span class="blocked-badge">{statusLabel('blocked')}</span> : null}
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
        <span class="spacer" />
        <button type="button" class="chip" onClick={(e) => p.onOpenCategory(rectOf(e))}>
          <span>{item.category_name ?? t('category.uncategorized', 'Uncategorized')}</span>
          <ChevronDown />
        </button>
        {p.hideStatus ? null : (
          <button
            type="button"
            class="status-btn"
            onClick={(e) => p.onOpenStatus(rectOf(e))}
          >
            <span>{statusLabel(statusChoiceState(item.state))}</span>
            <ChevronDown />
          </button>
        )}
        <button
          type="button"
          class="send-btn"
          title={t('card.send_to_agent', 'Send to Agent')}
          aria-label={t('card.send_to_agent', 'Send to Agent')}
          onClick={() => p.onSendToAgent()}
        >
          <svg
            aria-hidden="true"
            width="16"
            height="16"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            stroke-linecap="round"
            stroke-linejoin="round"
          >
            <path d="M14.536 21.686a.5.5 0 0 0 .937-.024l6.5-19a.496.496 0 0 0-.635-.635l-19 6.5a.5.5 0 0 0-.024.937l7.93 3.18a2 2 0 0 1 1.112 1.11z" />
            <path d="m21.854 2.147-10.94 10.939" />
          </svg>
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
