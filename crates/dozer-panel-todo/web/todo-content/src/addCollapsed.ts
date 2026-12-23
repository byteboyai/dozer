/** 添加框的收起状态:所有项目共用,重启后保持;首次默认展开。 */
const KEY = 'dozer.todo.add.collapsed';

type Store = Pick<Storage, 'getItem' | 'setItem'>;

function defaultStore(): Store | null {
  try {
    return typeof localStorage !== 'undefined' ? localStorage : null;
  } catch {
    return null;
  }
}

export function loadCollapsed(store: Store | null = defaultStore()): boolean {
  try {
    return store?.getItem(KEY) === '1';
  } catch {
    return false;
  }
}

export function saveCollapsed(v: boolean, store: Store | null = defaultStore()): void {
  try {
    store?.setItem(KEY, v ? '1' : '0');
  } catch {
    // 写不了(配额/隐私模式)时本次运行内照常生效。
  }
}
