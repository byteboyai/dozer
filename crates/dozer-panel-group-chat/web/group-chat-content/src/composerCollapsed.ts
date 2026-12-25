/** 输入框的收起状态:所有群共用,重启后保持;首次默认展开。 */
const KEY = 'dozer.group_chat.composer.collapsed';

type Store = Pick<Storage, 'getItem' | 'setItem'>;

function defaultStore(): Store | null {
  try {
    return typeof localStorage !== 'undefined' && localStorage ? localStorage : null;
  } catch {
    return null;
  }
}

export function loadCollapsed(): boolean {
  try {
    return defaultStore()?.getItem(KEY) === '1';
  } catch {
    return false;
  }
}

export function saveCollapsed(v: boolean): void {
  try {
    defaultStore()?.setItem(KEY, v ? '1' : '0');
  } catch {
    // 写不了(配额/隐私模式)时本次运行内照常生效。
  }
}
