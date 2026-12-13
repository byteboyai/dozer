// 视图位置的读取(纯函数,便于单测)。
//
// 不能用 `view.viewport.from`:那是**渲染**范围,包含屏幕外预渲染的二十多行,
// 拿它当首行去还原,每次都会往上爬一截。

export interface ScrolledView {
  /** 文档顶部在屏幕上的纵坐标。 */
  documentTop: number;
  scrollDOM: { getBoundingClientRect(): { top: number } };
  lineBlockAtHeight(height: number): { from: number };
  state: { doc: { lineAt(pos: number): { number: number } } };
}

/** 容忍还原滚动后的亚像素误差(差不到 2px 仍算对齐在本行)。 */
const TOLERANCE_PX = 2;

/** 屏幕上第一行的行号(1-based,页面内的本地行号)。 */
export function firstVisibleLine(view: ScrolledView): number {
  const scrolled = view.scrollDOM.getBoundingClientRect().top - view.documentTop;
  const block = view.lineBlockAtHeight(Math.max(0, scrolled + TOLERANCE_PX));
  return view.state.doc.lineAt(block.from).number;
}
