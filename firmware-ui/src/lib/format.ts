/** Formatting helpers (tested). */
import { translate, type Language } from "./i18n";

/** `1 d 02:03:04` or `02:03:04`. */
export function uptime(secs: number, lang: Language): string {
  const d = Math.floor(secs / 86400);
  const hms = [Math.floor(secs / 3600) % 24, Math.floor(secs / 60) % 60, Math.floor(secs) % 60]
    .map((n) => String(n).padStart(2, "0"))
    .join(":");
  return d > 0 ? `${translate(lang, "age.d", { n: d })} ${hms}` : hms;
}

/** Seconds as `m:ss`. */
export function minutesSeconds(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

/** Bytes as KB/MB with the language's number format. */
export function bytes(n: number, lang: Language): string {
  const fmt = (v: number, unit: string) => `${v.toLocaleString(lang, { maximumFractionDigits: 1 })} ${unit}`;
  if (n >= 1024 * 1024) return fmt(n / (1024 * 1024), "MB");
  if (n >= 1024) return fmt(n / 1024, "KB");
  return `${n} B`;
}

/** Hex string as pairs separated by spaces. */
export function spacedHex(hex: string): string {
  return hex.replace(/(..)(?=.)/g, "$1 ");
}

/** Local time of day with milliseconds. */
export function timeOfDay(ms: number, lang: Language): string {
  const d = new Date(ms);
  return `${d.toLocaleTimeString(lang, { hour12: false })}.${String(d.getMilliseconds()).padStart(3, "0")}`;
}

/** A master address typed as hex (`ff`, `0x31`); `null` if not a byte. */
export function parseHexByte(text: string): number | null {
  const s = text.trim().toLowerCase().replace(/^0x/, "");
  if (!/^[0-9a-f]{1,2}$/.test(s)) return null;
  return parseInt(s, 16);
}

/** Whether `addr` is an eBUS master address (both nibbles 0, 1, 3, 7 or F). */
export function isMasterAddress(addr: number): boolean {
  const ok = [0x0, 0x1, 0x3, 0x7, 0xf];
  return ok.includes(addr & 0x0f) && ok.includes(addr >> 4);
}
