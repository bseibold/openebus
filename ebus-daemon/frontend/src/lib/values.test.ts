import { describe, expect, it } from "vitest";
import { appendBounded, applyTelegram, countTelegram, groupByCategory, heatingCop, matches, valueLabel, type TelegramFilter } from "./values";
import type { CategoryInfo, Status, TelegramInfo } from "./api/types";

function telegram(over: Partial<TelegramInfo> = {}): TelegramInfo {
  return {
    time: 1000,
    src: "30",
    dst: "08",
    pb: "50",
    sb: "22",
    data: "cc0c00",
    response: "5300",
    unanswered: false,
    rejected: false,
    device: "heatpump",
    message: "register_5022",
    readings: [{ name: "outside_temp", value: 8.3, unit: "°C" }],
    ...over,
  };
}

const all: TelegramFilter = { address: "", command: "", text: "", decoded: "all" };

describe("applyTelegram", () => {
  it("adds and updates values, sorted", () => {
    let d = applyTelegram([], telegram());
    d = applyTelegram(d, telegram({ time: 2000, readings: [{ name: "a", value: "x" }] }));
    d = applyTelegram(d, telegram({ time: 3000, readings: [{ name: "outside_temp", value: 8.4, unit: "°C" }] }));
    d = applyTelegram(d, telegram({ device: "controller", readings: [{ name: "b", value: 1 }] }));
    expect(d.map((x) => x.device)).toEqual(["controller", "heatpump"]);
    expect(d[1]!.values).toEqual([
      { name: "a", value: "x", unit: null, label: null, label_texts: null, text: null, category: null, time: 2000 },
      { name: "outside_temp", value: 8.4, unit: "°C", label: null, label_texts: null, text: null, category: null, time: 3000 },
    ]);
  });

  it("ignores undecoded telegrams", () => {
    const d = applyTelegram([], telegram({ device: null, readings: [] }));
    expect(d).toEqual([]);
  });
});

describe("countTelegram", () => {
  it("counts decoded telegrams like the daemon", () => {
    const status = { telegrams: 10, decoded: 8, unanswered: 0, rejected: 0, bus_errors: 2 } as Status;
    const decoded = countTelegram(status, { device: "heat_pump" } as TelegramInfo);
    expect([decoded.telegrams, decoded.decoded, decoded.bus_errors]).toEqual([11, 9, 2]);
    const other = countTelegram(decoded, { device: null } as unknown as TelegramInfo);
    expect([other.telegrams, other.decoded]).toEqual([12, 9]);
    const unanswered = countTelegram(other, { device: null, unanswered: true } as unknown as TelegramInfo);
    expect([unanswered.telegrams, unanswered.decoded, unanswered.unanswered]).toEqual([13, 9, 1]);
  });
});

describe("appendBounded", () => {
  it("keeps the newest entries", () => {
    expect(appendBounded([1, 2, 3], 4, 3)).toEqual([2, 3, 4]);
    expect(appendBounded([1], 2, 3)).toEqual([1, 2]);
  });
});

describe("matches", () => {
  it("filters by address, command, text and decoding", () => {
    const t = telegram();
    expect(matches(t, all)).toBe(true);
    expect(matches(t, { ...all, address: "08" })).toBe(true);
    expect(matches(t, { ...all, address: "30" })).toBe(true);
    expect(matches(t, { ...all, address: "51" })).toBe(false);
    expect(matches(t, { ...all, command: "50 22" })).toBe(true);
    expect(matches(t, { ...all, command: "07" })).toBe(false);
    expect(matches(t, { ...all, text: "OUTSIDE" })).toBe(true);
    expect(matches(t, { ...all, text: "heat" })).toBe(true);
    expect(matches(t, { ...all, decoded: "no" })).toBe(false);
    expect(matches(telegram({ device: null, readings: [] }), { ...all, decoded: "no" })).toBe(true);
  });
});

describe("groupByCategory", () => {
  const categories: CategoryInfo[] = [
    { name: "outside", title: "Outside", titles: { en: "Outside", de: "Außen" }, collapsed: false },
    { name: "power", title: "Power", titles: { en: "Power" }, collapsed: false },
    { name: "unknown", title: "Unknown", titles: { en: "Unknown" }, collapsed: true },
  ];
  const v = (name: string, category: string | null, value: number | string = 1, text: Record<string, string> | null = null) => ({
    name,
    value,
    unit: null,
    label: null,
    label_texts: null,
    text,
    category,
    time: 0,
  });

  it("groups in category order, with Other last", () => {
    const groups = groupByCategory(
      [
        { device: "heatpump", values: [v("outside_temp", "outside"), v("reg_1", "unknown"), v("x", null), v("y", "nope")] },
        { device: "system", values: [v("avg", "outside")] },
      ],
      categories,
    );
    expect(groups.map((g) => [g.name, g.items.map((i) => `${i.device}.${i.value.name}`)])).toEqual([
      ["outside", ["system.avg", "heatpump.outside_temp"]],
      ["unknown", ["heatpump.reg_1"]],
      ["other", ["heatpump.x", "heatpump.y"]],
    ]);
    expect(groups[1]!.collapsed).toBe(true);
    expect(groups[2]!.title).toBe("Other");
  });

  it("uses titles and descriptions in the language", () => {
    const devices = [
      {
        device: "heatpump",
        values: [
          v("outside_temp", "outside", 1, { en: "Outside temperature", de: "Außentemperatur" }),
          v("avg", "outside", 1, { en: "Average" }),
          v("x", null),
        ],
      },
    ];
    const groups = groupByCategory(devices, categories, "de");
    expect(groups.map((g) => [g.title, g.items.map((i) => i.title)])).toEqual([
      ["Außen", ["Außentemperatur", "Average"]],
      ["Sonstiges", ["x"]],
    ]);
    expect(valueLabel({ label: "heating", label_texts: { en: "heating", de: "Heizen" } }, "de")).toBe("Heizen");
    expect(valueLabel({ label: "heating", label_texts: null }, "de")).toBe("heating");
  });

  it("computes the COP only while heating", () => {
    const hp = (heat: number, power: number, state: number) => [
      { device: "heatpump", values: [v("heat_output", "power", heat), v("electrical_power", "power", power), v("state", "operation", state)] },
    ];
    expect(heatingCop(hp(3800, 600, 129))).toEqual({ cop: 6.33, time: 0 });
    expect(heatingCop(hp(100, 600, 133))).toBeNull();
    expect(heatingCop(hp(3800, 0, 129))).toBeNull();
    expect(heatingCop([])).toBeNull();
  });
});
