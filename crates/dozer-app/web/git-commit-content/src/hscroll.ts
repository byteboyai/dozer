import { useEffect, useRef } from 'preact/hooks';

/**
 * 每个文件一份的横向滚动:条形 sticky 在视口底部,文件再长也不用滚到末尾才够得到。
 * `measure` 返回需要滚动的最大像素数(<= 0 表示没有超长行,条形隐藏)。
 * 滚动量写到 `--hl-x`,由 CSS 只平移行文本,行号和 +/- 列不动。
 */
export function useHScroll(
  measure: (root: HTMLElement) => number,
  deps: unknown[],
) {
  const rootRef = useRef<HTMLDivElement>(null);
  const barRef = useRef<HTMLDivElement>(null);
  const innerRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const root = rootRef.current;
    const bar = barRef.current;
    const inner = innerRef.current;
    if (!root || !bar || !inner) return;
    let raf = 0;

    const update = () => {
      const overflow = Math.ceil(measure(root));
      if (overflow > 0) {
        bar.classList.add('is-active');
        // 条形可视宽约等于 root 宽;原生 range = inner 宽 - 条形可视宽。
        inner.style.width = `${bar.clientWidth + overflow}px`;
      } else {
        bar.classList.remove('is-active');
        inner.style.width = '0px';
        root.style.setProperty('--hl-x', '0px');
        bar.scrollLeft = 0;
      }
    };
    const schedule = () => {
      if (raf) return;
      raf = requestAnimationFrame(() => {
        raf = 0;
        update();
      });
    };

    update();
    const ro = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(schedule);
    ro?.observe(root);
    window.addEventListener('resize', schedule);
    return () => {
      if (raf) cancelAnimationFrame(raf);
      ro?.disconnect();
      window.removeEventListener('resize', schedule);
    };
  }, deps);

  const onScroll = (e: Event) => {
    const x = (e.currentTarget as HTMLElement).scrollLeft;
    rootRef.current?.style.setProperty('--hl-x', `${x}px`);
  };
  const onWheel = (e: WheelEvent) => {
    const bar = barRef.current;
    if (!bar || !bar.classList.contains('is-active')) return;
    if (Math.abs(e.deltaX) <= Math.abs(e.deltaY) || e.deltaX === 0) return;
    bar.scrollLeft += e.deltaX;
    e.preventDefault();
  };
  return { rootRef, barRef, innerRef, onScroll, onWheel };
}
