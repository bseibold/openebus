/** Pure state updates of the live data (tested). */
import type { CategoryInfo, CurrentValue, DeviceValues, Status, TelegramInfo } from "./api/types";
import { pick, translate, type Language } from "./i18n";

/** Applies the readings of a telegram to the latest values (new array). */
export function applyTelegram(devices: DeviceValues[], t: TelegramInfo): DeviceValues[] {
  if (!t.device || t.readings.length === 0) return devices;
  const index = devices.findIndex((d) => d.device === t.device);
  const old = index >= 0 ? devices[index]!.values : [];
  const values = [...old];
  for (const r of t.readings) {
    const v: CurrentValue = {
      name: r.name,
      value: r.value,
      unit: r.unit ?? null,
      label: r.label ?? null,
      label_texts: r.label_texts ?? null,
      text: r.text ?? null,
      category: r.category ?? null,
      time: t.time,
    };
    const i = values.findIndex((x) => x.name === r.name);
    if (i >= 0) values[i] = v;
    else values.push(v);
  }
  values.sort((a, b) => a.name.localeCompare(b.name));
  const updated = { device: t.device, values };
  const out = [...devices];
  if (index >= 0) out[index] = updated;
  else {
    out.push(updated);
    out.sort((a, b) => a.device.localeCompare(b.device));
  }
  return out;
}

/** Appends to a list that keeps at most `max` entries. */
export function appendBounded<T>(list: T[], item: T, max: number): T[] {
  const out = list.length >= max ? list.slice(list.length - max + 1) : [...list];
  out.push(item);
  return out;
}

/** The counters after one more telegram, as the daemon counts them (new object). */
export function countTelegram(status: Status, telegram: TelegramInfo): Status {
  return {
    ...status,
    telegrams: status.telegrams + 1,
    decoded: status.decoded + (telegram.device != null ? 1 : 0),
    unanswered: status.unanswered + (telegram.unanswered ? 1 : 0),
    rejected: status.rejected + (telegram.rejected ? 1 : 0),
  };
}

export interface TelegramFilter {
  /** Address (hex) as source or destination. */
  address: string;
  /** Command `pbsb` (hex), prefix match. */
  command: string;
  /** Device name, field name or description, substring. */
  text: string;
  /** Only decoded / only undecoded telegrams. */
  decoded: "all" | "yes" | "no";
}

export function matches(t: TelegramInfo, f: TelegramFilter): boolean {
  const address = f.address.trim().toLowerCase();
  if (address && t.src !== address && t.dst !== address) return false;
  const command = f.command.replace(/\s/g, "").toLowerCase();
  if (command && !(t.pb + t.sb).startsWith(command)) return false;
  const text = f.text.trim().toLowerCase();
  if (
    text &&
    !(t.device ?? "").toLowerCase().includes(text) &&
    !t.readings.some(
      (r) =>
        r.name.toLowerCase().includes(text) || Object.values(r.text ?? {}).some((d) => d.toLowerCase().includes(text)),
    )
  )
    return false;
  if (f.decoded === "yes" && !t.device) return false;
  if (f.decoded === "no" && t.device) return false;
  return true;
}

/** Name of a value for people: its description in `lang`, else its name. */
export function valueTitle(v: { name: string; text?: Record<string, string> | null }, lang: Language): string {
  return pick(v.text, lang) ?? v.name;
}

/** Label of a value in `lang`, if it has one. */
export function valueLabel(
  v: { label?: string | null; label_texts?: Record<string, string> | null },
  lang: Language,
): string | null {
  return pick(v.label_texts, lang) ?? v.label ?? null;
}

/** A value as shown in a category: with its device and display title. */
export interface Item {
  device: string;
  title: string;
  value: CurrentValue;
}

export interface Group {
  name: string;
  title: string;
  collapsed: boolean;
  items: Item[];
}

/** Values whose category is missing or unknown. */
export const OTHER = "other";

/**
 * Groups the values by category, in the categories' order; values without a
 * (known) category go to "Other" at the end. Empty groups are left out.
 * Titles are in `lang`; within a group, items are sorted by title, then device.
 */
export function groupByCategory(devices: DeviceValues[], categories: CategoryInfo[], lang: Language = "en"): Group[] {
  const groups = new Map<string, Group>();
  for (const c of categories) {
    groups.set(c.name, { name: c.name, title: pick(c.titles, lang) ?? c.title, collapsed: c.collapsed, items: [] });
  }
  const other: Group = { name: OTHER, title: translate(lang, "overview.other"), collapsed: false, items: [] };
  for (const d of devices) {
    for (const v of d.values) {
      (groups.get(v.category ?? "") ?? other).items.push({ device: d.device, title: valueTitle(v, lang), value: v });
    }
  }
  const out = [...groups.values(), other].filter((g) => g.items.length > 0);
  for (const g of out) {
    g.items.sort((a, b) => a.title.localeCompare(b.title, lang) || a.device.localeCompare(b.device));
  }
  return out;
}

function find(devices: DeviceValues[], device: string, name: string): CurrentValue | undefined {
  return devices.find((d) => d.device === device)?.values.find((v) => v.name === name);
}

/**
 * COP while heating: heat output / electrical power of the heat pump. Only
 * while it heats (state 133 is cooling, where heat_output does not show the
 * cooling power) and the compressor draws power; else null.
 */
export function heatingCop(devices: DeviceValues[]): { cop: number; time: number } | null {
  const heat = find(devices, "heatpump", "heat_output");
  const power = find(devices, "heatpump", "electrical_power");
  const state = find(devices, "heatpump", "state");
  if (!heat || !power || typeof heat.value !== "number" || typeof power.value !== "number") return null;
  if (power.value <= 0 || heat.value <= 0 || state?.value === 133) return null;
  return { cop: Math.round((heat.value / power.value) * 100) / 100, time: Math.min(heat.time, power.time) };
}
