// 测试专用:DOMPurify 在导入时抓全局 window,所以要排在它之前导入。
// @ts-ignore jsdom 只在测试里用,不装类型包。
import { JSDOM } from 'jsdom';

(globalThis as { window?: unknown }).window = new JSDOM('').window;
