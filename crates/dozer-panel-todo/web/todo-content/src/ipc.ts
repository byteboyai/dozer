import type { OutEvent } from './types.ts';

declare global {
  interface Window {
    ipc?: { postMessage(body: string): void };
    __dozer?: { dispatch(json: string): void };
  }
}

export function send(event: OutEvent): void {
  window.ipc?.postMessage(JSON.stringify(event));
}

/** 网页想要的鼠标光标:WebKit 自己设的光标会被窗口级 cursor rect 盖回箭头,
 *  所以按悬停元素的 CSS `cursor` 报给宿主,由宿主设(见 Rust `host_cursor_update`)。 */
export function installCursorReporter(doc: Document = document): void {
  let last = '';
  let sentAt = 0;
  // 拖拽期间由 App 经 `setDragCursor` 覆盖;非拖拽时回到指针命中元素的 CSS 光标。
  let forced = '';
  const report = (name: string) => {
    const now = Date.now();
    // 变化时立刻报;没变也每 150ms 补报一次,宿主那边可能已在指针移出又移回时
    // 把记录清掉(快速进出 webview 不一定有 pointerleave)。
    if (name === last && now - sentAt < 150) return;
    last = name;
    sentAt = now;
    window.ipc?.postMessage(`{"kind":"cursor","value":"${name}"}`);
  };
  doc.addEventListener(
    'pointermove',
    (e) => {
      if (forced) return report(forced);
      const el = e.target as Element | null;
      if (!el || !el.closest) return report('default');
      // 按钮(含里面的文字/图标)一律手型,不依赖命中的是哪个子节点。
      const clickable = el.closest('button, [role="button"], a[href], .menu-item, .calendar-cell');
      if (clickable && !(clickable as HTMLButtonElement).disabled) return report('pointer');
      const css = getComputedStyle(el).cursor;
      // `auto` 在输入框上浏览器会显示 I 形,这里要显式报 text。
      report(css === 'auto' && el.closest('input, textarea') ? 'text' : css);
    },
    true,
  );
  const leave = () => {
    last = '';
    report('default');
  };
  doc.documentElement.addEventListener('pointerleave', leave);
  doc.addEventListener('mouseleave', leave);

  /** 拖拽期间覆盖光标:`move` = 十字移动箭头;传空串恢复跟随命中元素。 */
  window.setDragCursor = (name: string) => {
    forced = name;
    last = '';
    report(name || 'default');
  };
}

declare global {
  interface Window {
    /** 拖拽进行中由面板 App 调用,覆盖光标;空串恢复。见 `installCursorReporter`。 */
    setDragCursor?(name: string): void;
  }
}
