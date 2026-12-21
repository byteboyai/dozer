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
  let last = 'default';
  const report = (name: string) => {
    if (name === last) return;
    last = name;
    window.ipc?.postMessage(`{"kind":"cursor","value":"${name}"}`);
  };
  doc.addEventListener(
    'pointermove',
    (e) => {
      const el = e.target as Element | null;
      if (!el) return report('default');
      const css = getComputedStyle(el).cursor;
      // `auto` 在输入框上浏览器会显示 I 形,这里要显式报 text。
      report(css === 'auto' && el.closest('input, textarea') ? 'text' : css);
    },
    true,
  );
  doc.documentElement.addEventListener('pointerleave', () => report('default'));
}
