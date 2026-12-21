import type { ComponentChildren } from 'preact';
import type { TodoCard as Card, TodoState } from '../types.ts';
import { BOARD_STATES, boardColumns, canDropInto } from '../board.ts';
import { STATUS_META, statusLabel } from '../statusMeta.ts';
import { t } from '../i18n.ts';

interface Props {
  items: Card[];
  /** 正在拖动的卡片(已越过阈值)与指针悬停的列 */
  dragId: number | null;
  overState: TodoState | null;
  renderCard(it: Card): ComponentChildren;
}

export function Board(p: Props) {
  const cols = boardColumns(p.items);
  return (
    <div class="board">
      {BOARD_STATES.map((s) => {
        const blocked = p.dragId !== null && !canDropInto(s);
        const over = p.dragId !== null && p.overState === s;
        return (
          <div
            key={s}
            class={`board-col${over ? (blocked ? ' is-blocked' : ' is-over') : ''}`}
            data-state={s}
            title={over && blocked ? t('board.drop_blocked', 'Cards cannot be dropped here') : undefined}
          >
            <div class="board-col-head" style={{ color: STATUS_META[s].color }}>
              <span>{statusLabel(s)}</span>
              <span class="board-col-count">{cols[s].length}</span>
            </div>
            <div class="board-col-body">{cols[s].map((it) => p.renderCard(it))}</div>
          </div>
        );
      })}
    </div>
  );
}
