import type { ComponentChildren } from 'preact';
import type { TodoCard as Card, TodoState } from '../types.ts';
import { BOARD_STATES, boardColumns } from '../board.ts';
import { STATUS_META, statusLabel } from '../statusMeta.ts';

interface Props {
  items: Card[];
  /** 正在拖动的卡片(已越过阈值)与指针悬停的列 */
  dragId: number | null;
  overState: TodoState | null;
  renderCard(it: Card): ComponentChildren;
  /** 已完成列的总数与“更多”按钮(列里只放了最近的一部分) */
  doneTotal?: number;
  doneFooter?: ComponentChildren;
}

export function Board(p: Props) {
  const cols = boardColumns(p.items);
  return (
    <div class="board">
      {BOARD_STATES.map((s) => {
        const over = p.dragId !== null && p.overState === s;
        return (
          <div
            key={s}
            class={`board-col${over ? ' is-over' : ''}`}
            data-state={s}
          >
            <div class="board-col-head" style={{ color: STATUS_META[s].color }}>
              <span>{statusLabel(s)}</span>
              <span class="board-col-count">{s === 'done' ? p.doneTotal ?? cols[s].length : cols[s].length}</span>
            </div>
            <div class="board-col-body">
              {cols[s].map((it) => p.renderCard(it))}
              {s === 'done' ? p.doneFooter : null}
            </div>
          </div>
        );
      })}
    </div>
  );
}
