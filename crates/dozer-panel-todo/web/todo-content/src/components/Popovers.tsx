import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import type { CategoryRow, SetStatusTarget } from '../types.ts';
import { STATUS_META, statusLabel } from '../statusMeta.ts';
import { t } from '../i18n.ts';
import { placePopover, type Rect } from '../popover.ts';
import {
  displayPlanDate,
  formatPlanDate,
  monthGrid,
  parsePlanDate,
  shiftMonth,
} from '../calendar.ts';

export type PopoverState =
  | { kind: 'status'; id: number; anchor: Rect; current: string }
  | { kind: 'calendar'; id: number; anchor: Rect; planDate: string | null }
  | { kind: 'dateRange'; anchor: Rect }
  | { kind: 'addCalendar'; anchor: Rect; planDate: string | null }
  | { kind: 'addCategory'; anchor: Rect; currentId: number | null }
  | { kind: 'category'; id: number; anchor: Rect; currentId: number | null };

interface Props {
  state: PopoverState;
  categories: CategoryRow[];
  today: { year: number; month: number; day: number };
  dateFrom: string | null;
  dateTo: string | null;
  onClose(): void;
  onPickStatus(id: number, target: SetStatusTarget | 'in_progress'): void;
  onPickDate(id: number, date: string): void;
  onPickDateFrom(date: string): void;
  onPickDateTo(date: string): void;
  onClearDateRange(): void;
  onPickCategory(id: number, categoryId: number | null): void;
  onPickAddDate(date: string): void;
  onPickAddCategory(categoryId: number | null): void;
}

export function Popover(p: Props) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<{ x: number; y: number }>({ x: 0, y: 0 });

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    setPos(
      placePopover(
        p.state.anchor,
        { w: el.offsetWidth, h: el.offsetHeight },
        { w: window.innerWidth, h: window.innerHeight },
      ),
    );
  }, [p.state]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.isComposing) p.onClose();
    };
    window.addEventListener('keydown', onKey);
    window.addEventListener('resize', p.onClose);
    return () => {
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('resize', p.onClose);
    };
  }, [p.onClose]);

  return (
    <div class="popover-layer" onPointerDown={() => p.onClose()}>
      <div
        ref={ref}
        class={`popover popover-${p.state.kind.startsWith('add') ? p.state.kind.slice(3).toLowerCase() : p.state.kind}`}
        style={{ left: `${pos.x}px`, top: `${pos.y}px` }}
        onPointerDown={(e) => e.stopPropagation()}
      >
        {renderBody(p)}
      </div>
    </div>
  );
}

function renderBody(p: Props) {
  const s = p.state;
  switch (s.kind) {
    case 'status':
      return (['pending', 'suspended', 'in_progress', 'blocked', 'review', 'done'] as const).map((st) => (
        <button
          type="button"
          class="menu-item"
          style={{ color: STATUS_META[st].color }}
          onClick={() => p.onPickStatus(s.id, st)}
        >
          {statusLabel(st)}
        </button>
      ));
    case 'dateRange':
      return (
        <RangeCalendar
          from={p.dateFrom}
          to={p.dateTo}
          today={p.today}
          onPickFrom={p.onPickDateFrom}
          onPickTo={p.onPickDateTo}
          onClear={p.onClearDateRange}
        />
      );
    case 'addCalendar':
      return <Calendar id={0} planDate={s.planDate} today={p.today} onPick={(_, date) => p.onPickAddDate(date)} />;
    case 'addCategory':
    case 'category': {
      const pick = (c: number | null) => (s.kind === 'category' ? p.onPickCategory(s.id, c) : p.onPickAddCategory(c));
      return (
        <>
          <button type="button" class={`menu-item${s.currentId === null ? ' is-current' : ''}`} onClick={() => pick(null)}>
            {t('category.uncategorized', 'Uncategorized')}
          </button>
          {p.categories.map((c) => (
            <button
              type="button"
              class={`menu-item${s.currentId === c.id ? ' is-current' : ''}`}
              style={{ paddingLeft: `${10 + c.depth * 14}px` }}
              onClick={() => pick(c.id)}
            >
              {c.name}
            </button>
          ))}
        </>
      );
    }
    case 'calendar':
      return <Calendar id={s.id} planDate={s.planDate} today={p.today} onPick={p.onPickDate} />;
  }
}

const WEEKDAY_KEYS: Array<[string, string]> = [
  ['weekday.0', 'Su'],
  ['weekday.1', 'Mo'],
  ['weekday.2', 'Tu'],
  ['weekday.3', 'We'],
  ['weekday.4', 'Th'],
  ['weekday.5', 'Fr'],
  ['weekday.6', 'Sa'],
];

function RangeCalendar(props: {
  from: string | null;
  to: string | null;
  today: { year: number; month: number; day: number };
  onPickFrom(date: string): void;
  onPickTo(date: string): void;
  onClear(): void;
}) {
  const from = parsePlanDate(props.from);
  const to = parsePlanDate(props.to);
  const initial = from ?? to;
  const [ym, setYm] = useState(
    initial ? { y: initial.y, m: initial.m } : { y: props.today.year, m: props.today.month },
  );
  // 已选开始且还没选结束 → 默认编辑结束;否则默认编辑开始。
  const [active, setActive] = useState<'from' | 'to'>(props.from && !props.to ? 'to' : 'from');
  const cells = monthGrid(ym.y, ym.m);
  const inRange = (y: number, m: number, d: number): boolean => {
    if (!from || !to) return false;
    const day = formatPlanDate(y, m, d);
    const a = formatPlanDate(from.y, from.m, from.d);
    const b = formatPlanDate(to.y, to.m, to.d);
    const lo = a <= b ? a : b;
    const hi = a <= b ? b : a;
    return day >= lo && day <= hi;
  };
  const isEndpoint = (y: number, m: number, d: number): boolean =>
    (from?.y === y && from?.m === m && from?.d === d) ||
    (to?.y === y && to?.m === m && to?.d === d);
  return (
    <div class="calendar range-calendar">
      <div class="range-endpoints">
        <button
          type="button"
          class={`range-endpoint${active === 'from' ? ' is-active' : ''}`}
          onClick={() => {
            setActive('from');
            if (from) setYm({ y: from.y, m: from.m });
          }}
        >
          <span class="range-endpoint-label">{t('date_range.from', 'From')}</span>
          <span>{props.from ? displayPlanDate(props.from, props.today.year) : t('date_range.any', 'Any')}</span>
        </button>
        <button
          type="button"
          class={`range-endpoint${active === 'to' ? ' is-active' : ''}`}
          onClick={() => {
            setActive('to');
            if (to) setYm({ y: to.y, m: to.m });
          }}
        >
          <span class="range-endpoint-label">{t('date_range.to', 'To')}</span>
          <span>{props.to ? displayPlanDate(props.to, props.today.year) : t('date_range.any', 'Any')}</span>
        </button>
      </div>
      <div class="calendar-head">
        <button type="button" class="icon-btn" onClick={() => setYm(shiftMonth(ym.y, ym.m, -1))}>
          ‹
        </button>
        <span class="calendar-title">{`${ym.y}-${String(ym.m).padStart(2, '0')}`}</span>
        <button type="button" class="icon-btn" onClick={() => setYm(shiftMonth(ym.y, ym.m, 1))}>
          ›
        </button>
      </div>
      <div class="calendar-grid">
        {WEEKDAY_KEYS.map(([k, fb]) => (
          <span class="calendar-weekday">{t(k, fb)}</span>
        ))}
        {cells.map((d) =>
          d === null ? (
            <span class="calendar-cell empty" />
          ) : (
            <button
              type="button"
              class={`calendar-cell${isEndpoint(ym.y, ym.m, d) ? ' is-selected' : inRange(ym.y, ym.m, d) ? ' is-range' : ''}`}
              onClick={() => {
                const date = formatPlanDate(ym.y, ym.m, d);
                if (active === 'from') props.onPickFrom(date);
                else props.onPickTo(date);
              }}
            >
              {d}
            </button>
          ),
        )}
      </div>
      <div class="range-actions">
        <button
          type="button"
          class="menu-item range-clear"
          disabled={!props.from && !props.to}
          onClick={() => props.onClear()}
        >
          {t('date_range.clear', 'Clear date range')}
        </button>
      </div>
    </div>
  );
}

function Calendar(props: {
  id: number;
  planDate: string | null;
  today: { year: number; month: number; day: number };
  onPick(id: number, date: string): void;
}) {
  const planned = parsePlanDate(props.planDate);
  // 初始年月:有计划日期用它的年月,否则今年今月(同原生)。
  const [ym, setYm] = useState(
    planned ? { y: planned.y, m: planned.m } : { y: props.today.year, m: props.today.month },
  );
  // 高亮:有计划日期高亮它,否则高亮今天(同原生 `selected_md`)。
  const sel = planned ?? { y: props.today.year, m: props.today.month, d: props.today.day };
  const cells = monthGrid(ym.y, ym.m);
  return (
    <div class="calendar">
      <div class="calendar-head">
        <button type="button" class="icon-btn" onClick={() => setYm(shiftMonth(ym.y, ym.m, -1))}>
          ‹
        </button>
        <span class="calendar-title">{`${ym.y}-${String(ym.m).padStart(2, '0')}`}</span>
        <button type="button" class="icon-btn" onClick={() => setYm(shiftMonth(ym.y, ym.m, 1))}>
          ›
        </button>
      </div>
      <div class="calendar-grid">
        {WEEKDAY_KEYS.map(([k, fb]) => (
          <span class="calendar-weekday">{t(k, fb)}</span>
        ))}
        {cells.map((d) =>
          d === null ? (
            <span class="calendar-cell empty" />
          ) : (
            <button
              type="button"
              class={`calendar-cell${sel.y === ym.y && sel.m === ym.m && sel.d === d ? ' is-selected' : ''}`}
              onClick={() => props.onPick(props.id, formatPlanDate(ym.y, ym.m, d))}
            >
              {d}
            </button>
          ),
        )}
      </div>
    </div>
  );
}
