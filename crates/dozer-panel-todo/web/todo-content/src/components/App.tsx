import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import type { ViewPayload, SetStatusTarget, TodoState, TodoCard as CardData } from '../types.ts';
import { send } from '../ipc.ts';
import { UiStore } from '../uiStore.ts';
import { EMPTY_DATE_RANGE, visibleItems } from '../filter.ts';
import { splitSegments, limitDone, DONE_PAGE } from '../segments.ts';
import { boardColumns } from '../board.ts';
import { afterIdForMove, slotWithinGroup, isNoopMove, moveToSlot, reconcilePendingOrder, slotFromY } from '../reorder.ts';
import { decideAdd, decideEdit } from '../limits.ts';
import { NewTaskTracker } from '../newTasks.ts';
import { Toolbar } from './Toolbar.tsx';
import { TodoCard } from './TodoCard.tsx';
import { AddBox } from './AddBox.tsx';
import { loadCollapsed, saveCollapsed } from '../addCollapsed.ts';
import { Popover, type PopoverState } from './Popovers.tsx';
import { SegmentDivider, EmptyHint } from './Segment.tsx';
import { Board } from './Board.tsx';
import { dropTarget } from '../board.ts';
import { formatNumber } from '../segments.ts';
import { t } from '../i18n.ts';

const DRAG_THRESHOLD = 4;
/** 新增任务卡片动效时长(与 styles.css 的 `todo-card-fresh` 动画一致)。 */
const FRESH_MS = 1600;
/** 搜索时 loading 至少显示多久。 */
const SEARCH_MS = 300;
/** 视图状态回存给宿主的防抖间隔。 */
const SNAPSHOT_MS = 150;

interface DragState {
  id: number;
  startY: number;
  active: boolean;
  slot: number;
}

interface BoardDrag {
  id: number;
  from: TodoState;
  startX: number;
  startY: number;
  active: boolean;
  x: number;
  y: number;
  over: TodoState | null;
}

export function App({ payload }: { payload: ViewPayload }) {
  const store = useRef(new UiStore()).current;
  const [, bump] = useState(0);
  const rerender = () => bump((n) => n + 1);
  const scrollRef = useRef<HTMLDivElement>(null);
  const [popover, setPopover] = useState<PopoverState | null>(null);
  const [addCollapsed, setAddCollapsed] = useState(() => loadCollapsed());
  const [editingId, setEditingId] = useState<number | null>(null);
  const [drag, setDrag] = useState<DragState | null>(null);
  // 放下后保持的预览顺序,直到权威推送到达(见 `reconcilePendingOrder`)。
  const [pendingOrder, setPendingOrder] = useState<number[] | null>(null);
  const [bdrag, setBdrag] = useState<BoardDrag | null>(null);
  const bdragRef = useRef<BoardDrag | null>(null);
  bdragRef.current = bdrag;
  const dragRef = useRef<DragState | null>(null);
  dragRef.current = drag;

  // 刷新时新出现任务的短暂动效:按任务 id 与上一次已知集合比对(见 newTasks.ts)。
  const trackerRef = useRef<NewTaskTracker | null>(null);
  if (!trackerRef.current) trackerRef.current = new NewTaskTracker();
  const rootRef = useRef<HTMLDivElement>(null);
  const lastPayloadRef = useRef<ViewPayload | null>(null);
  const freshViewRef = useRef<string | null>(null);
  const [freshIds, setFreshIds] = useState<ReadonlySet<number>>(() => new Set());
  const freshTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pendingFreshRef = useRef<Array<{ projectId: number; ids: number[] }>>([]);
  const canAnimateNow = () => {
    const el = rootRef.current;
    if (!el || document.hidden) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  };
  const startFresh = (projectId: number, ids: number[]) => {
    if (!ids.length) return;
    trackerRef.current!.commitPlayed(projectId, ids);
    setFreshIds((prev) => {
      const next = new Set(prev);
      for (const id of ids) next.add(id);
      return next;
    });
    if (freshTimerRef.current) clearTimeout(freshTimerRef.current);
    freshTimerRef.current = setTimeout(() => {
      freshTimerRef.current = null;
      setFreshIds(new Set());
    }, FRESH_MS);
  };
  const flushPendingFresh = () => {
    if (!pendingFreshRef.current.length || !canAnimateNow()) return;
    const pending = pendingFreshRef.current;
    pendingFreshRef.current = [];
    for (const it of pending) startFresh(it.projectId, it.ids);
  };

  const { scrollToTop } = store.onPayload(payload);
  const ui = store.get(payload.project_id);

  useEffect(() => {
    if (scrollToTop && scrollRef.current) scrollRef.current.scrollTop = 0;
  }, [scrollToTop, payload.scroll_nonce]);

  // 新推送到达:识别本次新出现的任务并播放一次动效;面板不可见时先暂存,
  // 等它重新可见(或页面重新挂载后从持久化已知集合里)补播。
  useEffect(() => {
    if (lastPayloadRef.current === payload) return;
    lastPayloadRef.current = payload;
    const view = `${payload.project_id}|${payload.category_key}`;
    const viewChanged = freshViewRef.current !== view;
    freshViewRef.current = view;
    const ids = trackerRef.current!.onPayload(payload);
    if (!ids.length) {
      // 同一视图的后续推送(状态回存、选中高亮等)不打断正在播的动效。
      if (!viewChanged) return;
      pendingFreshRef.current = [];
      setFreshIds(new Set());
      if (freshTimerRef.current) {
        clearTimeout(freshTimerRef.current);
        freshTimerRef.current = null;
      }
      return;
    }
    if (canAnimateNow()) {
      startFresh(payload.project_id, ids);
    } else {
      pendingFreshRef.current.push({ projectId: payload.project_id, ids });
    }
  }, [payload]);

  useEffect(() => {
    if (typeof IntersectionObserver === 'undefined' || !rootRef.current) return;
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((e) => e.isIntersecting)) flushPendingFresh();
    });
    observer.observe(rootRef.current);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    document.addEventListener('visibilitychange', flushPendingFresh);
    return () => {
      document.removeEventListener('visibilitychange', flushPendingFresh);
      if (freshTimerRef.current) clearTimeout(freshTimerRef.current);
    };
  }, []);

  // 宿主在原生区域被点击、或窗口失焦时发来:网页自己看不到这些点击,弹层要靠它收起。
  useEffect(() => {
    const dismiss = () => setPopover(null);
    window.addEventListener('dozer-dismiss', dismiss);
    return () => window.removeEventListener('dozer-dismiss', dismiss);
  }, []);

  // 切换项目:收起弹层、取消编辑与拖拽(各项目的草稿与搜索由 UiStore 保留)。
  useEffect(() => {
    setPopover(null);
    setEditingId(null);
    setDrag(null);
    setBdrag(null);
    setPendingOrder(null);
    stopSearching();
    // 网页重建或切回项目时回到原来的滚动位置。
    if (scrollRef.current) scrollRef.current.scrollTop = ui.scrollTop;
  }, [payload.project_id]);

  // 面板切走时网页会被销毁:视图状态回存给宿主,重建时随推送带回。
  const snapshotRef = useRef<string | null>(null);
  useEffect(() => {
    const state = JSON.stringify(ui);
    if (state === (snapshotRef.current ?? payload.ui_state)) return;
    const timer = setTimeout(() => {
      snapshotRef.current = state;
      send({ kind: 'ui_state', project_id: payload.project_id, state });
    }, SNAPSHOT_MS);
    return () => clearTimeout(timer);
  });

  // 滚动不必每帧重渲染,停下来后渲染一次,让上面的回存带上滚动位置。
  const scrollSaveRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const saveScrollSoon = () => {
    if (scrollSaveRef.current) clearTimeout(scrollSaveRef.current);
    scrollSaveRef.current = setTimeout(rerender, SNAPSHOT_MS);
  };
  const onListScroll = (e: Event) => {
    ui.scrollTop = (e.currentTarget as HTMLElement).scrollTop;
    saveScrollSoon();
  };
  // 看板有多个滚动容器(整排横向、各列纵向);scroll 不冒泡,在外层用捕获阶段统一收。
  const boardRef = useRef<HTMLDivElement>(null);
  const onBoardScroll = (e: Event) => {
    const el = e.target as HTMLElement;
    const state = el.closest<HTMLElement>('.board-col')?.dataset.state;
    if (el === boardRef.current) ui.boardLeft = el.scrollLeft;
    else if (state && el.classList.contains('board-col-body')) ui.boardTops[state] = el.scrollTop;
    else return;
    saveScrollSoon();
  };
  useEffect(() => {
    const wrap = boardRef.current;
    if (!wrap) return;
    wrap.scrollLeft = ui.boardLeft;
    for (const col of wrap.querySelectorAll<HTMLElement>('.board-col')) {
      col.querySelector('.board-col-body')!.scrollTop = ui.boardTops[col.dataset.state!] ?? 0;
    }
  }, [payload.project_id, payload.view]);

  const visible = useMemo(
    () =>
      visibleItems(
        payload.items,
        ui.search,
        payload.view === 'board' ? EMPTY_DATE_RANGE : { from: ui.dateFrom, to: ui.dateTo },
      ),
    [payload.items, ui.search, ui.dateFrom, ui.dateTo, payload.view],
  );
  const { shown, doneTotal } = limitDone(visible, ui.doneLimit);
  const segs = splitSegments(shown);
  const moreDone =
    doneTotal > ui.doneLimit ? (
      <button
        type="button"
        class="icon-btn done-more"
        title={t('done.more', 'Show more')}
        aria-label={t('done.more', 'Show more')}
        onClick={() => {
          ui.doneLimit += DONE_PAGE;
          rerender();
        }}
      >
        …
      </button>
    ) : null;

  // 拖动期间的预览顺序(只在进行中段)
  const activeIds = segs.active.map((i) => i.id);
  const settledPending = reconcilePendingOrder(pendingOrder, activeIds);
  // 受阻任务置顶只是显示顺序:落库要按存储顺序换算,拖动也不能跨组。
  const blockedIds = new Set(segs.active.filter((i) => i.state === 'blocked').map((i) => i.id));
  const storedIds = shown.filter((i) => i.segment !== 'done').map((i) => i.id);
  const previewIds =
    drag && drag.active
      ? moveToSlot(activeIds, drag.id, slotWithinGroup(activeIds, blockedIds, drag.id, drag.slot))
      : settledPending ?? activeIds;
  const activeById = new Map(segs.active.map((i) => [i.id, i]));
  const activeOrdered = previewIds.map((id) => activeById.get(id)!).filter(Boolean);
  // 详情弹窗"同组":列表视图 = 当前筛选可见、跨分段按显示顺序;看板视图 = 卡片所在那一列。
  const detailGroupFor = (it: CardData): number[] => {
    if (payload.view === 'board') {
      const cols = boardColumns(shown);
      return (cols[it.state] ?? []).map((c) => c.id);
    }
    return [...segs.active, ...segs.done].map((c) => c.id);
  };

  // 服务端顺序追上预览(或条目集合变了)后清掉待定预览。
  useEffect(() => {
    if (pendingOrder !== null && settledPending === null) setPendingOrder(null);
  }, [pendingOrder, settledPending]);
  // 落库被拒时服务端顺序永远追不上:超时后回退到权威顺序(Rust 侧已发 Toast)。
  useEffect(() => {
    if (pendingOrder === null) return;
    const t = setTimeout(() => setPendingOrder(null), 2000);
    return () => clearTimeout(t);
  }, [pendingOrder]);

  const [searching, setSearching] = useState(false);
  const searchTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const stopSearching = () => {
    if (searchTimerRef.current) clearTimeout(searchTimerRef.current);
    searchTimerRef.current = null;
    setSearching(false);
  };
  // 过滤是页面内即时完成的,快到看不出来:先转圈一小会儿,结果和动画对得上。
  // `explicit` = 按钮/回车;失焦提交时搜索词没变就什么都不做。
  const submitSearch = (explicit: boolean) => {
    if (!explicit && ui.searchDraft === ui.search) return;
    stopSearching();
    const apply = () => {
      ui.search = ui.searchDraft;
      rerender();
    };
    if (window.matchMedia?.('(prefers-reduced-motion: reduce)').matches) return apply();
    setSearching(true);
    searchTimerRef.current = setTimeout(() => {
      stopSearching();
      apply();
    }, SEARCH_MS);
  };

  const submitAdd = () => {
    const d = decideAdd(ui.addDraft);
    if (d.action !== 'send') return; // 空草稿不发;超长保留草稿(不静默丢字)
    send({ kind: 'add', text: d.text, category_id: ui.addCategory, plan_date: ui.addDate });
    // 分类保留上次选择,日期清空。
    ui.addDraft = '';
    ui.addDate = null;
    rerender();
  };

  const onCardPointerDown = (id: number) => (e: PointerEvent) => {
    if (payload.view === 'board') {
      const item = payload.items.find((i) => i.id === id);
      const tg = e.target as HTMLElement;
      if (!item || editingId !== null || e.button !== 0 || tg.closest('button, textarea, input')) return;
      setBdrag({ id, from: item.state, startX: e.clientX, startY: e.clientY, active: false, x: e.clientX, y: e.clientY, over: null });
      return;
    }
    if (!activeById.has(id) || editingId !== null || e.button !== 0) return;
    const target = e.target as HTMLElement;
    if (target.closest('button, textarea, input')) return; // 点按钮/输入不触发拖拽
    setDrag({ id, startY: e.clientY, active: false, slot: activeIds.indexOf(id) });
  };

  useEffect(() => {
    if (!drag) return;
    const onMove = (e: PointerEvent) => {
      setDrag((d) => {
        if (!d) return d;
        const moved = d.active || Math.abs(e.clientY - d.startY) > DRAG_THRESHOLD;
        if (!moved) return d;
        const rows = Array.from(document.querySelectorAll<HTMLElement>('.segment-active .todo-card')).map((el) => {
          const r = el.getBoundingClientRect();
          return { id: Number(el.dataset.id), top: r.top, bottom: r.bottom };
        });
        return { ...d, active: true, slot: slotFromY(rows, d.id, e.clientY) };
      });
    };
    const finish = (commit: boolean) => {
      const d = dragRef.current;
      const slot = d ? slotWithinGroup(activeIds, blockedIds, d.id, d.slot) : 0;
      if (d && d.active && commit && !isNoopMove(activeIds, d.id, slot)) {
        setPendingOrder(moveToSlot(activeIds, d.id, slot));
        const after_id = afterIdForMove({
          stored: storedIds, visible: activeIds, blocked: blockedIds, dragged: d.id, slot,
        });
        send({ kind: 'reorder', id: d.id, after_id });
      }
      setDrag(null);
    };
    const onUp = () => finish(true);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') finish(false);
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('keydown', onKey);
    };
  }, [drag?.id, activeIds.join(',')]);

  // 看板拖动:越过阈值后跟随指针,悬停的列高亮;放下时换状态(「进行中」不收)。
  useEffect(() => {
    if (!bdrag) return;
    const colAt = (x: number, y: number): TodoState | null => {
      const el = document.elementFromPoint(x, y)?.closest<HTMLElement>('.board-col');
      return (el?.dataset.state as TodoState | undefined) ?? null;
    };
    const onMove = (e: PointerEvent) => {
      setBdrag((d) => {
        if (!d) return d;
        const moved = d.active || Math.hypot(e.clientX - d.startX, e.clientY - d.startY) > DRAG_THRESHOLD;
        if (!moved) return d;
        return { ...d, active: true, x: e.clientX, y: e.clientY, over: colAt(e.clientX, e.clientY) };
      });
    };
    const finish = (commit: boolean) => {
      const d = bdragRef.current;
      if (d && d.active && commit) {
        const target = dropTarget(d.from, d.over);
        if (target) send({ kind: 'set_status', id: d.id, state: target });
      }
      setBdrag(null);
    };
    const onUp = () => finish(true);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') finish(false);
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('keydown', onKey);
    };
  }, [bdrag?.id]);

  // 越过阈值进入拖拽后:整个面板显示移动光标、禁止选中文字;放下/取消时恢复。
  const dragging = !!drag?.active || !!bdrag?.active;
  useEffect(() => {
    if (!dragging) return;
    const block = (e: Event) => e.preventDefault();
    document.body.classList.add('is-card-dragging');
    // 越过阈值之前可能已经划出了一点选区。
    window.getSelection()?.removeAllRanges();
    document.addEventListener('selectstart', block);
    window.setDragCursor?.('move');
    return () => {
      document.body.classList.remove('is-card-dragging');
      document.removeEventListener('selectstart', block);
      window.setDragCursor?.('');
    };
  }, [dragging]);

  const openPopover = (p: PopoverState) => {
    setEditingId(null);
    setPopover(p);
  };
  const rect = (r: DOMRect) => ({ left: r.left, top: r.top, right: r.right, bottom: r.bottom });

  const renderCard = (it: CardData, draggable: boolean) => (
    <TodoCard
      key={it.id}
      item={it}
      todayYear={payload.today.year}
      selected={ui.selectedId === it.id}
      draggable={draggable}
      hideStatus={payload.view === 'board'}
      dragging={(!!drag && drag.active && drag.id === it.id) || (!!bdrag && bdrag.active && bdrag.id === it.id)}
      fresh={freshIds.has(it.id)}
      editing={editingId === it.id}
      onSelect={() => {
        ui.selectedId = it.id;
        rerender();
      }}
      onCommitEdit={(text) => {
        const d = decideEdit(text, it.text);
        if (d.action === 'keep') return; // 超长:继续编辑,不丢改动
        setEditingId(null);
        if (d.action === 'send') send({ kind: 'edit_text', id: it.id, text: d.text });
      }}
      onCancelEdit={() => setEditingId(null)}
      onOpenCategory={(a) => openPopover({ kind: 'category', id: it.id, anchor: rect(a), currentId: it.category_id })}
      onOpenCalendar={(a) => openPopover({ kind: 'calendar', id: it.id, anchor: rect(a), planDate: it.plan_date })}
      onOpenStatus={(a) => openPopover({ kind: 'status', id: it.id, anchor: rect(a), current: it.state })}
      onSendToAgent={() => {
        setPopover(null);
        send({ kind: 'send_to_agent', id: it.id });
      }}
      onOpenDetail={() => send({ kind: 'open_detail', id: it.id, group: detailGroupFor(it) })}
      onPointerDown={onCardPointerDown(it.id)}
    />
  );

  const pickStatus = (id: number, target: SetStatusTarget) => {
    send({ kind: 'set_status', id, state: target });
    setPopover(null);
  };

  const hasAny = segs.active.length + segs.done.length > 0;
  const addHeight = ui.addHeight ?? payload.add_height_px;

  return (
    <div class="todo-root" ref={rootRef}>
      <Toolbar
        searchDraft={ui.searchDraft}
        highlight={ui.searchDraft !== '' || ui.search !== ''}
        searching={searching}
        showDateRange={payload.view !== 'board'}
        dateFrom={ui.dateFrom}
        dateTo={ui.dateTo}
        todayYear={payload.today.year}
        onOpenDateRange={(a) => openPopover({ kind: 'dateRange', anchor: rect(a) })}
        onClearDateRange={() => {
          ui.dateFrom = null;
          ui.dateTo = null;
          rerender();
        }}
        onDraft={(v) => {
          ui.searchDraft = v;
          rerender();
        }}
        onSubmit={submitSearch}
      />
      {payload.view === 'board' ? (
        <div class="todo-board-wrap" ref={boardRef} onScrollCapture={onBoardScroll}>
          <Board
            items={shown}
            doneTotal={doneTotal}
            doneFooter={moreDone}
            dragId={bdrag && bdrag.active ? bdrag.id : null}
            overState={bdrag ? bdrag.over : null}
            renderCard={(it) => renderCard(it, true)}
          />
        </div>
      ) : (
      <div class="todo-scroll" ref={scrollRef} onScroll={onListScroll}>
        {!hasAny ? (
          <EmptyHint>{t('empty.no_match', 'No matching tasks')}</EmptyHint>
        ) : (
          <>
            <div class="segment segment-active">{activeOrdered.map((it) => renderCard(it, true))}</div>
            {segs.done.length > 0 ? (
              <div class="segment segment-done">
                <SegmentDivider label={t('status.done', 'Done')} />
                {segs.done.map((it) => renderCard(it, false))}
                {moreDone}
              </div>
            ) : null}
          </>
        )}
      </div>
      )}
      {bdrag && bdrag.active ? (
        <div class="board-ghost" style={{ left: `${bdrag.x + 8}px`, top: `${bdrag.y + 8}px` }}>
          {formatNumber(bdrag.id)}
        </div>
      ) : null}
      <AddBox
        draft={ui.addDraft}
        height={addHeight}
        onDraft={(v) => {
          ui.addDraft = v;
          rerender();
        }}
        onSubmit={submitAdd}
        collapsed={addCollapsed}
        onCollapsed={(v) => {
          setAddCollapsed(v);
          saveCollapsed(v);
          setPopover(null);
        }}
        categoryName={payload.categories.find((c) => c.id === ui.addCategory)?.name ?? t('category.uncategorized', 'Uncategorized')}
        date={ui.addDate}
        todayYear={payload.today.year}
        onOpenCategory={(a) => openPopover({ kind: 'addCategory', anchor: rect(a), currentId: ui.addCategory })}
        onOpenDate={(a) => openPopover({ kind: 'addCalendar', anchor: rect(a), planDate: ui.addDate })}
        onClearDate={() => {
          ui.addDate = null;
          rerender();
        }}
        onHeight={(px, commit) => {
          ui.addHeight = px;
          rerender();
          if (commit) send({ kind: 'add_height', px });
        }}
      />
      {popover ? (
        <Popover
          state={popover}
          categories={payload.categories}
          today={payload.today}
          dateFrom={ui.dateFrom}
          dateTo={ui.dateTo}
          onClose={() => setPopover(null)}
          onPickStatus={pickStatus}
          onPickDate={(id, date) => {
            send({ kind: 'set_plan_date', id, date });
            setPopover(null);
          }}
          onPickDateFrom={(date) => {
            ui.dateFrom = date;
            rerender();
          }}
          onPickDateTo={(date) => {
            ui.dateTo = date;
            rerender();
          }}
          onClearDateRange={() => {
            ui.dateFrom = null;
            ui.dateTo = null;
            rerender();
          }}
          onPickAddDate={(date) => {
            ui.addDate = date;
            setPopover(null);
            rerender();
          }}
          onPickAddCategory={(categoryId) => {
            ui.addCategory = categoryId;
            setPopover(null);
            rerender();
          }}
          onPickCategory={(id, categoryId) => {
            send({ kind: 'set_category', id, category_id: categoryId });
            setPopover(null);
          }}
        />
      ) : null}
    </div>
  );
}
