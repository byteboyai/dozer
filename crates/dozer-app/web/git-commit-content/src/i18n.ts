/**
 * Git 提交详情网页前端 i18n。资源是构建期静态打包的 `dozer.git_log` 语言包
 * (与 Rust 侧读同一份 JSON),离线、无 CDN、无运行时 fetch。
 */

import {
  Resolver,
  type Bundle,
  type ResourceSet,
} from '../../shared/i18n/i18n.ts';
import en from '../../../locales/panels/git_log/en.json' with { type: 'json' };
import zhCN from '../../../locales/panels/git_log/zh-CN.json' with {
  type: 'json',
};
import type { ChangeKind, CommitTask } from './types.ts';

const OWNER = 'dozer.git_log';
const DEFAULT_LOCALE = 'en';

const bundles: Record<string, Bundle> = {
  en: en as Bundle,
  'zh-CN': zhCN as Bundle,
};

const set: ResourceSet = {
  owner: OWNER,
  defaultLocale: DEFAULT_LOCALE,
  bundles,
};

const resolver = new Resolver();
resolver.insert(set);

let currentLocale = DEFAULT_LOCALE;

export function setLocale(locale: string): void {
  currentLocale = locale;
}

export function getLocale(): string {
  return currentLocale;
}

export function t(
  key: string,
  fallback: string,
  args?: Record<string, string>,
): string {
  return resolver.resolve({ owner: OWNER, key, fallback, args }, currentLocale);
}

export function taskStateLabel(state: CommitTask['state']): string {
  switch (state) {
    case 'pending':
      return t('detail.tasks.state.pending', 'To do');
    case 'in_progress':
      return t('detail.tasks.state.in_progress', 'In progress');
    case 'review':
      return t('detail.tasks.state.review', 'In review');
    case 'blocked':
      return t('detail.tasks.state.blocked', 'Blocked');
    case 'done':
      return t('detail.tasks.state.done', 'Done');
    case 'suggested':
      return t('detail.tasks.state.suggested', 'Suggested');
  }
}

export function statusLabel(status: ChangeKind): string {
  switch (status) {
    case 'added':
      return t('file.status.added', 'Added');
    case 'modified':
      return t('file.status.modified', 'Modified');
    case 'deleted':
      return t('file.status.deleted', 'Deleted');
    case 'renamed':
      return t('file.status.renamed', 'Renamed');
    case 'copied':
      return t('file.status.copied', 'Copied');
    case 'type_change':
      return t('file.status.type_change', 'Type changed');
  }
}
