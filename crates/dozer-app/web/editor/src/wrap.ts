/** 单行超过这么多字符时视为"超长行":只给这类文件开启 soft wrap。 */
export const LONG_LINE_SOFT_WRAP_CHARS = 4000;

/** 文本里是否含超长行(连续非换行字符超过阈值)。只读扫描,不修改文本。 */
export function needsSoftWrap(text: string): boolean {
  let run = 0;
  for (let i = 0; i < text.length; i++) {
    if (text.charCodeAt(i) === 10) {
      run = 0;
      continue;
    }
    run += 1;
    if (run > LONG_LINE_SOFT_WRAP_CHARS) return true;
  }
  return false;
}
