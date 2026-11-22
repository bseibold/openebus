import { describe, expect, it } from "vitest";
import { MESSAGES, detectLanguage, pick, translate } from "./i18n";

describe("i18n", () => {
  it("translates with parameters", () => {
    expect(translate("en", "monitor.shown", { shown: 3, total: 10 })).toBe("Newest first; 3 shown of the last 10 telegrams.");
    expect(translate("de", "system.ago", { age: "5 min" })).toBe("vor 5 min");
    expect(translate("de", "status.adapter")).toBe("Adapter: {state}");
  });

  it("has every message in every language", () => {
    const keys = Object.keys(MESSAGES.en).sort();
    expect(Object.keys(MESSAGES.de).sort()).toEqual(keys);
    for (const text of Object.values(MESSAGES.de)) expect(text).not.toBe("");
  });

  it("picks definition texts with fallback", () => {
    expect(pick({ en: "Mode", de: "Betriebsart" }, "de")).toBe("Betriebsart");
    expect(pick({ en: "Mode" }, "de")).toBe("Mode");
    expect(pick(null, "de")).toBeNull();
  });

  it("detects the language", () => {
    expect(detectLanguage("de", ["en-US"])).toBe("de");
    expect(detectLanguage(null, ["fr-FR", "de-AT", "en"])).toBe("de");
    expect(detectLanguage("xx", ["fr"])).toBe("en");
  });
});
