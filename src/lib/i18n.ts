import en from "../locales/en.json";
import zhCN from "../locales/zh-CN.json";
import type { ResolvedLocale } from "../types/ipc";

export type TranslationKey = keyof typeof en;

const DICTIONARIES: Record<ResolvedLocale, Record<TranslationKey, string>> = {
  en,
  "zh-CN": zhCN,
};

export function translate(
  locale: ResolvedLocale,
  key: TranslationKey,
  params?: Record<string, string | number>,
): string {
  const dict = DICTIONARIES[locale] ?? DICTIONARIES.en;
  let value = dict[key] ?? DICTIONARIES.en[key] ?? key;

  if (params) {
    for (const [paramKey, paramValue] of Object.entries(params)) {
      value = value.replaceAll(`{${paramKey}}`, String(paramValue));
    }
  }

  return value;
}

export function createTranslator(locale: ResolvedLocale) {
  return (key: TranslationKey, params?: Record<string, string | number>) =>
    translate(locale, key, params);
}
