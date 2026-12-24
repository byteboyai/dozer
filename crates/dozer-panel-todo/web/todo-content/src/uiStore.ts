import type { ViewPayload } from './types.ts';
import { DONE_PAGE } from './segments.ts';

/** 每个项目各自保留的纯前端视图状态(不回传 Rust)。 */
export interface ProjectUi {
  /** 已生效的搜索词(回车 / 点按钮 / 失焦提交后) */
  search: string;
  /** 搜索框草稿 */
  searchDraft: string;
  /** 计划日期范围(YYYY-MM-DD),null = 该端不限 */
  dateFrom: string | null;
  dateTo: string | null;
  addDraft: string;
  /** “已完成”当前最多显示几条;换分类/来源/状态/项目回到默认 */
  doneLimit: number;
  /** 添加框选的分类(null = 未分类)与计划日期(null = 不填) */
  addCategory: number | null;
  addDate: string | null;
  /** 上一次用来定默认分类的左栏选中值 */
  addCategoryKey: string | null;
  addFailedSeq: number;
  /** 新增框当前高度(px);null = 用 payload.add_height_px */
  addHeight: number | null;
  /** 上一次见到的 category_key;null = 还没收到过推送 */
  categoryKey: string | null;
  selectedId: number | null;
  /** 上一次从 Rust 收到的 selected_id,用来判断"是否变化" */
  lastRustSelected: number | null;
  scrollNonce: number;
  scrollTop: number;
  /** 看板的横向滚动与各列的纵向滚动(键为列状态) */
  boardLeft: number;
  boardTops: Record<string, number>;
}

function fresh(): ProjectUi {
  return {
    search: '',
    searchDraft: '',
    dateFrom: null,
    dateTo: null,
    addDraft: '',
    doneLimit: DONE_PAGE,
    addCategory: null,
    addDate: null,
    addCategoryKey: null,
    addFailedSeq: 0,
    addHeight: null,
    categoryKey: null,
    selectedId: null,
    lastRustSelected: null,
    scrollNonce: 0,
    scrollTop: 0,
    boardLeft: 0,
    boardTops: {},
  };
}

function restore(state: string): ProjectUi {
  try {
    return { ...fresh(), ...(JSON.parse(state) as Partial<ProjectUi>) };
  } catch {
    return fresh();
  }
}

export class UiStore {
  private m = new Map<number, ProjectUi>();
  private lastProject: number | null = null;

  get(projectId: number): ProjectUi {
    let ui = this.m.get(projectId);
    if (!ui) {
      ui = fresh();
      this.m.set(projectId, ui);
    }
    return ui;
  }

  /** 应用一条推送带来的、需要前端状态响应的变化。返回是否应滚回顶部。 */
  onPayload(p: ViewPayload): { scrollToTop: boolean } {
    // 网页重建后第一次见到这个项目:用宿主保存的状态恢复。
    if (!this.m.has(p.project_id) && p.ui_state) this.m.set(p.project_id, restore(p.ui_state));
    const ui = this.get(p.project_id);
    if (this.lastProject !== p.project_id) {
      // 只有真正换项目才收起“已完成”;网页重建不算。
      if (this.lastProject !== null) ui.doneLimit = DONE_PAGE;
      this.lastProject = p.project_id;
    }
    // 分类切换:清搜索(草稿与生效词),沿用原生 `clear_search` 语义;不动新增草稿。
    if (ui.categoryKey !== null && ui.categoryKey !== p.category_key) {
      ui.search = '';
      ui.searchDraft = '';
      ui.doneLimit = DONE_PAGE;
    }
    ui.categoryKey = p.category_key;
    // 添加框的默认分类跟着左栏走;只有左栏分类选择变了才覆盖用户在框里的选择
    // (来源/状态筛选拼在 `|` 后面,不算)。只选中一个真实分类节点时默认它,
    // 多选或未选分类时默认未分类。
    const categoryKey = p.category_key.split('|')[0]!;
    if (categoryKey !== ui.addCategoryKey) {
      ui.addCategoryKey = categoryKey;
      const single = /^node:(\d+)$/.exec(categoryKey);
      ui.addCategory = single ? Number(single[1]) : null;
    }
    // 添加失败:框里没有新草稿时把原样内容填回去。
    if (p.add_failed && p.add_failed.seq !== ui.addFailedSeq) {
      ui.addFailedSeq = p.add_failed.seq;
      if (ui.addDraft === '') {
        ui.addDraft = p.add_failed.text;
        ui.addCategory = p.add_failed.category_id;
        ui.addDate = p.add_failed.plan_date;
      }
    }
    // Rust 的 selected_id 只在它"变化"时覆盖本地选择(新增后 2 秒高亮)。
    if (p.selected_id !== ui.lastRustSelected) {
      ui.selectedId = p.selected_id;
      ui.lastRustSelected = p.selected_id;
    }
    let scrollToTop = false;
    if (p.scroll_nonce !== ui.scrollNonce) {
      ui.scrollNonce = p.scroll_nonce;
      scrollToTop = true;
    }
    return { scrollToTop };
  }
}
