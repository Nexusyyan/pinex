import { describe, expect, it } from "vitest";
import en from "../locales/en.json";
import zhCN from "../locales/zh-CN.json";
import { translate } from "../lib/i18n";

function extractPlaceholders(value: string): string[] {
  const matches = value.match(/\{[a-zA-Z0-9_]+\}/g) ?? [];
  return [...matches].sort();
}

describe("i18n locales parity", () => {
  it("has 100% identical key sets between en.json and zh-CN.json", () => {
    const enKeys = Object.keys(en).sort();
    const zhKeys = Object.keys(zhCN).sort();
    expect(zhKeys).toEqual(enKeys);
    expect(enKeys.length).toBeGreaterThan(100);
  });

  it("has non-empty values and matching interpolation placeholders for every key", () => {
    for (const key of Object.keys(en) as Array<keyof typeof en>) {
      const enVal = en[key];
      const zhVal = zhCN[key];
      expect(enVal.trim().length, `empty en value for ${key}`).toBeGreaterThan(0);
      expect(zhVal.trim().length, `empty zh-CN value for ${key}`).toBeGreaterThan(0);
      expect(
        extractPlaceholders(zhVal),
        `placeholder mismatch for key ${key}`,
      ).toEqual(extractPlaceholders(enVal));
    }
  });

  it("keeps en.json strictly 7-bit ASCII while zh-CN.json provides Chinese copy", () => {
    const enSerialized = JSON.stringify(en);
    for (let i = 0; i < enSerialized.length; i++) {
      expect(enSerialized.charCodeAt(i)).toBeLessThanOrEqual(127);
    }

    const zhSerialized = JSON.stringify(zhCN);
    expect(/[\u4e00-\u9fff]/.test(zhSerialized)).toBe(true);
  });

  it("interpolates template parameters cleanly in both locales", () => {
    expect(translate("en", "titlebar.rssLabel", { mb: "14.2 MB" })).toBe(
      "14.2 MB RSS",
    );
    expect(translate("zh-CN", "titlebar.rssLabel", { mb: "14.2 MB" })).toContain(
      "14.2 MB",
    );
  });
});
