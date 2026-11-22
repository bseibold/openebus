import { describe, expect, it } from "vitest";
import { age, formatValue, parseByte, parseHex, spacedHex } from "./format";

describe("format", () => {
  it("formats values", () => {
    expect(formatValue(8.300000000001, "°C")).toBe("8.3 °C");
    expect(formatValue(39242, "kWh")).toBe("39242 kWh");
    expect(formatValue(4.8984375, "°C")).toBe("4.9 °C");
    expect(formatValue(47, "°C")).toBe("47 °C");
    expect(formatValue(1.25, "bar")).toBe("1.25 bar");
    expect(formatValue(10, null, "heating")).toBe("heating (10)");
    expect(formatValue("abc")).toBe("abc");
    expect(formatValue(4.8984375, "°C", null, "de")).toBe("4,9 °C");
    expect(formatValue(39242, "kWh", null, "de")).toBe("39242 kWh");
    expect(formatValue(1.25, "bar", null, "de")).toBe("1,25 bar");
    expect(formatValue(10, null, "Heizen", "de")).toBe("Heizen (10)");
  });

  it("formats ages", () => {
    expect(age(0, 12_000)).toBe("12 s");
    expect(age(0, 5 * 60_000)).toBe("5 min");
    expect(age(0, 3 * 3600_000)).toBe("3 h");
    expect(age(0, 2 * 86400_000)).toBe("2 d");
    expect(age(1000, 0)).toBe("0 s");
    expect(age(0, 2 * 86400_000, "de")).toBe("2 T");
  });

  it("parses hex input", () => {
    expect(parseHex("CC 0c-00")).toBe("cc0c00");
    expect(parseHex("")).toBe("");
    expect(parseHex("c")).toBeNull();
    expect(parseHex("zz")).toBeNull();
    expect(parseByte("8")).toBe("08");
    expect(parseByte("0xFE")).toBe("fe");
    expect(parseByte("123")).toBeNull();
    expect(spacedHex("cc0c00")).toBe("cc 0c 00");
    expect(spacedHex("")).toBe("");
  });
});
