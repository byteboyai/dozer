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
import type { ChangeKind } from './types.ts';
import { relativeTimeParts } from './time.ts';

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

export function relativeTimeText(unixSeconds: number, nowSeconds: number): string {
  const part = relativeTimeParts(unixSeconds, nowSeconds);
  const count = String(part.count);
  switch (part.unit) {
    case 'just_now':
      return t('time.just_now', 'just now');
    case 'minutes':
      return t('time.minutes_ago', '{count} minutes ago', { count });
    case 'hours':
      return t('time.hours_ago', '{count} hours ago', { count });
    case 'days':
      return t('time.days_ago', '{count} days ago', { count });
    case 'months':
      return t('time.months_ago', '{count} months ago', { count });
    case 'years':
      return t('time.years_ago', '{count} years ago', { count });
  }
}
