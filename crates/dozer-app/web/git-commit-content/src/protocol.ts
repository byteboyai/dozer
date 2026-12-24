import type { Payload } from './types.ts';

/** 语言上下文(spec §8):生效语言 + GUI 本地显示代。旧 Host 无此字段时按 `en` 处理。 */
export interface LocaleStamp {
  ui_locale: string;
  locale_revision: number;
}

export interface PushState {
  revision: number;
  payload: Payload | null;
  locale: string;
  localeRevision: number;
}

export const DEFAULT_LOCALE = 'en';

export function setDocumentLang(locale: string): void {
  if (typeof document !== 'undefined' && document.documentElement) {
    document.documentElement.lang = locale;
  }
}

/** 应用一条 Rust 推送。revision 小于已应用值的推送与无法解析的推送一律忽略。 */
export function applyEnvelope(prev: PushState, json: string): PushState {
  try {
    const env = JSON.parse(json) as {
      revision?: number;
      payload?: Payload;
      ui_locale?: string;
      locale_revision?: number;
    };
    if (!env.payload || typeof env.revision !== 'number') return prev;
    if (env.revision < prev.revision) return prev;
    const locale = typeof env.ui_locale === 'string' ? env.ui_locale : prev.locale;
    const localeRevision =
      typeof env.locale_revision === 'number'
        ? env.locale_revision
        : prev.localeRevision;
    setDocumentLang(locale);
    return { revision: env.revision, payload: env.payload, locale, localeRevision };
  } catch {
    return prev;
  }
}
