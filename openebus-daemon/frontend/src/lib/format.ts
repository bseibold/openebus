/** Formatting helpers (tested). */
import type { ValueOut } from "./api/types";
import { translate, type Language } from "./i18n";

/** Units shown with at most one decimal. */
const TEMPERATURE_UNITS = new Set(["°C", "K"]);

/** A number in the notation of `lang` (decimal comma in German), without
 * grouping and floating-point noise, with at most `decimals` decimals. */
export function formatNumber(n: number, lang: Language = "en", decimals = 6): string {
  return n.toLocaleString(lang, { maximumFractionDigits: decimals, useGrouping: false });
}

/** A value with its unit, or its label ("heating (10)"); temperatures with
 * at most one decimal. */
export function formatValue(value: ValueOut, unit?: string | null, label?: string | null, lang: Language = "en"): string {
  const decimals = unit && TEMPERATURE_UNITS.has(unit) ? 1 : 6;
  const text = typeof value === "number" ? formatNumber(value, lang, decimals) : value;
  if (label) return `${label} (${text})`;
  return unit ? `${text} ${unit}` : text;
}

/** Local time of day, `HH:MM:SS`. */
export function timeOfDay(ms: number, lang: Language = "en"): string {
  return new Date(ms).toLocaleTimeString(lang, { hour12: false });
}

/** Local date and time. */
export function dateTime(ms: number, lang: Language = "en"): string {
  return new Date(ms).toLocaleString(lang, { hour12: false });
}

/** "12 s", "5 min", "3 h", "2 d" between `then` and `now` (ms). */
export function age(then: number, now: number, lang: Language = "en"): string {
  const s = Math.max(0, Math.round((now - then) / 1000));
  if (s < 60) return translate(lang, "age.s", { n: s });
  if (s < 3600) return translate(lang, "age.min", { n: Math.floor(s / 60) });
  if (s < 86400) return translate(lang, "age.h", { n: Math.floor(s / 3600) });
  return translate(lang, "age.d", { n: Math.floor(s / 86400) });
}

/** Hex bytes with spaces: "cc0c00" -> "cc 0c 00". */
export function spacedHex(hex: string): string {
  return hex.match(/../g)?.join(" ") ?? "";
}

/** Normalises hex input ("CC 0c-00" -> "cc0c00"); null if invalid. */
export function parseHex(input: string): string | null {
  const hex = input.replace(/[\s:-]/g, "").toLowerCase();
  return /^([0-9a-f]{2})*$/.test(hex) ? hex : null;
}

/** One hex byte ("8" -> "08"); null if invalid. */
export function parseByte(input: string): string | null {
  const hex = input.trim().toLowerCase().replace(/^0x/, "");
  return /^[0-9a-f]{1,2}$/.test(hex) ? hex.padStart(2, "0") : null;
}
