/** 输入框自动长高的上限(px),超过后在框内滚动。 */
export const MAX_INPUT_HEIGHT = 360;

export interface Growable {
  scrollHeight: number;
  style: { height: string; overflowY: string };
}

/** 按正文高度调整文本框:不低于默认高 `base`,不高于 `MAX_INPUT_HEIGHT`。 */
export function fitHeight(el: Growable, base: number): void {
  // 先收回到自动高度,否则删掉文字后 scrollHeight 不会变小。
  el.style.height = 'auto';
  const needed = el.scrollHeight;
  el.style.height = `${Math.max(base, Math.min(needed, MAX_INPUT_HEIGHT))}px`;
  el.style.overflowY = needed > MAX_INPUT_HEIGHT ? 'auto' : 'hidden';
}
