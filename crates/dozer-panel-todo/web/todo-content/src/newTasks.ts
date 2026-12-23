import type { ViewPayload } from './types.ts';

/** 可注入的键值存储(测试用);浏览器里默认用 localStorage,不可用时退回内存。 */
export interface KeyValueStore {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

const STORAGE_KEY = 'dozer.todo.seenIds.v1';

function defaultStorage(): KeyValueStore | null {
  try {
    return typeof localStorage !== 'undefined' ? localStorage : null;
  } catch {
    return null;
  }
}

interface ProjectSeen {
  /** 已经播放过/首次加载时就视为已知的任务 id(含还没播的新 id 不在此集合)。 */
  ids: Set<number>;
  /** 上一次推送的筛选键(分类 + 来源),变了就不播放并重新吸收当前条目。 */
  categoryKey: string;
  initialized: boolean;
}

/**
 * 识别 Todo 列表刷新里“新出现”的任务 id,用作新增卡片动效。
 *
 * - 按任务 id 与已知集合比对,不看列表位置。
 * - 首次加载(没有持久化记录)、切换分类/来源筛选不播放;切换项目只对
 *   该项目真正新增的任务播放。
 * - 新 id 在 `commitPlayed` 之前不写入已知集合/持久化存储:面板不可见
 *   期间新增、页面被销毁后重新打开时,下次打开仍会补播。
 * - 非正数 id(乐观临时卡片)不参与,避免临时卡片换正式卡片重复播放。
 */
export class NewTaskTracker {
  private readonly map = new Map<number, ProjectSeen>();
  private readonly storage: KeyValueStore | null;
  private readonly stored: Record<string, number[]>;

  constructor(storage: KeyValueStore | null = defaultStorage()) {
    this.storage = storage;
    this.stored = this.readStored();
  }

  private readStored(): Record<string, number[]> {
    if (!this.storage) return {};
    try {
      const raw = this.storage.getItem(STORAGE_KEY);
      if (!raw) return {};
      const parsed = JSON.parse(raw) as unknown;
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
      const out: Record<string, number[]> = {};
      for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
        if (!Array.isArray(value)) continue;
        out[key] = value.filter((v): v is number => Number.isInteger(v) && v > 0);
      }
      return out;
    } catch {
      return {};
    }
  }

  private persist(): void {
    if (!this.storage) return;
    try {
      // 以存储里已有的为底:本次会话没访问过的项目不能被抹掉。
      const out: Record<string, number[]> = { ...this.stored };
      for (const [projectId, seen] of this.map) {
        out[String(projectId)] = [...seen.ids];
      }
      this.storage.setItem(STORAGE_KEY, JSON.stringify(out));
    } catch {
      // localStorage 不可写(隐私模式/配额)时只保留内存状态,不影响刷新。
    }
  }

  /** 处理一次新推送,返回本次应当播放动效的新任务 id(尚未记入已知集合)。 */
  onPayload(p: ViewPayload): number[] {
    const current = p.items.map((it) => it.id).filter((id) => id > 0);
    const storedList = this.stored[String(p.project_id)];
    let seen = this.map.get(p.project_id);
    if (!seen) {
      seen = {
        ids: new Set(Array.isArray(storedList) ? storedList : []),
        categoryKey: p.category_key,
        initialized: false,
      };
      this.map.set(p.project_id, seen);
    }
    if (!seen.initialized) {
      seen.initialized = true;
      seen.categoryKey = p.category_key;
      if (!Array.isArray(storedList)) {
        // 真正首次加载:只建立基线,不播放。
        for (const id of current) seen.ids.add(id);
        this.persist();
        return [];
      }
      return current.filter((id) => !seen.ids.has(id));
    }
    if (seen.categoryKey !== p.category_key) {
      // 切换分类或来源筛选:整批换了一批条目,不播放,把当前条目记为已知。
      seen.categoryKey = p.category_key;
      for (const id of current) seen.ids.add(id);
      this.persist();
      return [];
    }
    seen.categoryKey = p.category_key;
    return current.filter((id) => !seen.ids.has(id));
  }

  /** 动效真正开始播放(或即将播放)后,把这些 id 记为已知并持久化。 */
  commitPlayed(projectId: number, ids: Iterable<number>): void {
    const seen = this.map.get(projectId);
    if (!seen) return;
    let changed = false;
    for (const id of ids) {
      if (id > 0 && !seen.ids.has(id)) {
        seen.ids.add(id);
        changed = true;
      }
    }
    if (changed) this.persist();
  }
}
