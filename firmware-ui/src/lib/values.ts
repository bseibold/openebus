/** Decoded values of the standalone adapter, pure part (tested). */

/** Which device type is at which bus address (`POST /api/devices`). */
export interface DeviceSetting {
  /** Two hex digits. */
  address: string;
  name: string;
  /** Device type of the library, e.g. `wolf/cha`; absent: only a name. */
  type?: string;
}

export interface LibraryType {
  name: string;
  title: string;
  description: string;
  /** The definition is on the adapter (else it is downloaded when bound). */
  installed?: boolean;
}

export interface ValueItem {
  device: string;
  name: string;
  value: number | string;
  unit?: string;
  label?: string;
  text?: string;
  category?: string;
  age_s: number;
}

export interface ValueCategory {
  name: string;
  title: string;
  collapsed: boolean;
}

/** `GET /api/values`. */
export interface ValuesResponse {
  categories: ValueCategory[];
  devices: DeviceSetting[];
  count: number;
  /** Values not stored because the adapter's memory for them is full. */
  dropped: number;
  values: ValueItem[];
}

export interface CategoryGroup {
  /** `null`: values without category. */
  category: ValueCategory | null;
  values: ValueItem[];
}

export interface DeviceGroup {
  device: string;
  categories: CategoryGroup[];
}

/**
 * Values grouped by device (in order of first appearance, bound devices
 * first in their order), then by category in the library's display order
 * (values without category last), sorted by text within a category.
 */
export function groupValues(response: ValuesResponse): DeviceGroup[] {
  const order = new Map(response.categories.map((c, i) => [c.name, i]));
  const deviceOrder = new Map(response.devices.map((d, i) => [d.name, i]));
  const byDevice = new Map<string, ValueItem[]>();
  for (const v of response.values) {
    const list = byDevice.get(v.device) ?? [];
    list.push(v);
    byDevice.set(v.device, list);
  }
  const devices = [...byDevice.keys()].sort(
    (a, b) => (deviceOrder.get(a) ?? Infinity) - (deviceOrder.get(b) ?? Infinity),
  );
  return devices.map((device) => {
    const groups = new Map<string, ValueItem[]>();
    for (const v of byDevice.get(device)!) {
      const key = v.category ?? "";
      const list = groups.get(key) ?? [];
      list.push(v);
      groups.set(key, list);
    }
    const keys = [...groups.keys()].sort((a, b) => (order.get(a) ?? Infinity) - (order.get(b) ?? Infinity));
    return {
      device,
      categories: keys.map((key) => ({
        category: response.categories.find((c) => c.name === key) ?? null,
        values: groups.get(key)!.sort((a, b) => (a.text ?? a.name).localeCompare(b.text ?? b.name)),
      })),
    };
  });
}

/** A value as text: the label if there is one, else the number with unit. */
export function valueText(v: ValueItem, lang: string): string {
  if (v.label !== undefined) return v.label;
  if (typeof v.value === "string") return v.value;
  const n = v.value.toLocaleString(lang, { maximumFractionDigits: 3 });
  return v.unit ? `${n} ${v.unit}` : n;
}

/** Seconds as a short age: `12 s`, `5 min`, `3 h`. */
export function age(secs: number): string {
  if (secs < 60) return `${secs} s`;
  if (secs < 3600) return `${Math.floor(secs / 60)} min`;
  return `${Math.floor(secs / 3600)} h`;
}

/** A device name the adapter accepts (also used in MQTT topics). */
export function validDeviceName(name: string): boolean {
  return /^[A-Za-z0-9_-]{1,32}$/.test(name);
}
