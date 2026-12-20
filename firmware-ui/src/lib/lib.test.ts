import { describe, expect, it } from "vitest";
import { crc32 } from "./crc32";
import { bytes, minutesSeconds, isMasterAddress, parseHexByte, spacedHex, uptime } from "./format";
import { MESSAGES, detectLanguage, translate } from "./i18n";
import { appendBounded, entryOf, matches } from "./monitor";
import { uploadResult } from "./api";
import { validCaCert, validClientId, validHost, validPort, validTopic } from "./mqtt";
import { hrefFor, parseHash } from "./router";
import { age, groupValues, validDeviceName, valueText, type ValuesResponse } from "./values";

describe("crc32", () => {
  it("matches zlib", () => {
    // zlib.crc32(b"123456789") == 0xcbf43926
    expect(crc32(new TextEncoder().encode("123456789"))).toBe(0xcbf43926);
    expect(crc32(new Uint8Array())).toBe(0);
    // in two parts
    const a = new TextEncoder().encode("1234");
    const b = new TextEncoder().encode("56789");
    expect(crc32(b, crc32(a))).toBe(0xcbf43926);
  });
});

describe("format", () => {
  it("uptime", () => {
    expect(uptime(3723, "en")).toBe("01:02:03");
    expect(uptime(90061, "en")).toBe("1 d 01:01:01");
    expect(uptime(90061, "de")).toBe("1 T 01:01:01");
  });
  it("minutesSeconds", () => {
    expect(minutesSeconds(300)).toBe("5:00");
    expect(minutesSeconds(65)).toBe("1:05");
    expect(minutesSeconds(-3)).toBe("0:00");
  });
  it("bytes", () => {
    expect(bytes(512, "en")).toBe("512 B");
    expect(bytes(1536, "en")).toBe("1.5 KB");
    expect(bytes(4 * 1024 * 1024, "de")).toBe("4 MB");
  });
  it("hex", () => {
    expect(spacedHex("cc0c00")).toBe("cc 0c 00");
    expect(parseHexByte("0x31")).toBe(0x31);
    expect(parseHexByte("FF")).toBe(0xff);
    expect(parseHexByte("100")).toBeNull();
    expect(parseHexByte("zz")).toBeNull();
    expect(isMasterAddress(0xff)).toBe(true);
    expect(isMasterAddress(0x31)).toBe(true);
    expect(isMasterAddress(0x08)).toBe(false);
  });
});

describe("i18n", () => {
  it("German has every message", () => {
    expect(Object.keys(MESSAGES.de).sort()).toEqual(Object.keys(MESSAGES.en).sort());
  });
  it("translates with parameters", () => {
    expect(translate("en", "status.target", { min: 1, max: 2 })).toBe("target 1 … 2 µs");
    expect(detectLanguage(null, ["de-AT", "en"])).toBe("de");
    expect(detectLanguage("en", ["de"])).toBe("en");
  });
});

describe("monitor", () => {
  it("entries", () => {
    const t = entryOf(
      { type: "telegram", ts: 1, src: "30", dst: "ff", pb: "50", sb: "22", data: "cca82a", unanswered: true },
      42,
    );
    expect(t).toMatchObject({ kind: "telegram", src: "30", dst: "ff", unanswered: true, response: null, time: 42 });
    expect(entryOf({ type: "bus_error", ts: 1, error: "truncated telegram", raw: "30ff" }, 1)).toMatchObject({
      kind: "error",
      raw: "30ff",
    });
    expect(entryOf({ type: "hello" }, 1)).toBeNull();
    expect(
      entryOf({ type: "telegram", src: "30", dst: "03", pb: "50", sb: "23", data: "4f", rejected: true }, 1),
    ).toMatchObject({
      rejected: true,
      unanswered: false,
    });
    expect(matches(t!, { address: "FF", command: "" })).toBe(true);
    expect(matches(t!, { address: "08", command: "" })).toBe(false);
    expect(matches(t!, { address: "", command: "50 2" })).toBe(true);
    expect(matches(t!, { address: "", command: "0704" })).toBe(false);
    expect(appendBounded([1, 2, 3], 4, 3)).toEqual([2, 3, 4]);
  });
});

describe("api", () => {
  it("upload result", () => {
    expect(uploadResult("PROGRESS:1,2\nPROGRESS:2,2\nDONE:OTA Update Successful. Restarting...\n")).toEqual({
      ok: true,
      message: "OTA Update Successful. Restarting...",
    });
    expect(uploadResult("PROGRESS:1,2\nERROR:crc mismatch\n")).toEqual({ ok: false, message: "crc mismatch" });
    expect(uploadResult("")).toEqual({ ok: false, message: "no answer" });
  });
});

describe("router", () => {
  it("parses hashes", () => {
    expect(parseHash("")).toEqual({ name: "status", known: true });
    expect(parseHash("#/update")).toEqual({ name: "update", known: true });
    expect(parseHash("#/nope")).toEqual({ name: "status", known: false });
    expect(hrefFor("status")).toBe("#/");
    expect(hrefFor("monitor")).toBe("#/monitor");
  });
});

describe("values", () => {
  const response: ValuesResponse = {
    categories: [
      { name: "outside", title: "Outside", collapsed: false },
      { name: "water_side", title: "Water side", collapsed: false },
    ],
    devices: [
      { address: "08", name: "heatpump", type: "wolf/cha" },
      { address: "35", name: "controller", type: "wolf/bm-2" },
    ],
    count: 4,
    dropped: 0,
    values: [
      { device: "controller", name: "b", value: 1, age_s: 1 },
      { device: "heatpump", name: "flow", value: 30.5, unit: "°C", text: "Flow", category: "water_side", age_s: 2 },
      { device: "heatpump", name: "out", value: 8.3, unit: "°C", text: "Outside", category: "outside", age_s: 3 },
      { device: "heatpump", name: "mode", value: 1, label: "on", age_s: 4 },
    ],
  };
  it("groups by device and category", () => {
    const g = groupValues(response);
    expect(g.map((d) => d.device)).toEqual(["heatpump", "controller"]);
    expect(g[0]!.categories.map((c) => c.category?.name ?? null)).toEqual(["outside", "water_side", null]);
    expect(g[0]!.categories[0]!.values.map((v) => v.name)).toEqual(["out"]);
  });
  it("formats", () => {
    expect(valueText(response.values[2]!, "de")).toBe("8,3 °C");
    expect(valueText(response.values[3]!, "en")).toBe("on");
    expect(valueText({ device: "d", name: "t", value: "BAI", age_s: 0 }, "en")).toBe("BAI");
    expect(age(12)).toBe("12 s");
    expect(age(300)).toBe("5 min");
    expect(age(7200)).toBe("2 h");
    expect(validDeviceName("heat_pump-1")).toBe(true);
    expect(validDeviceName("a b")).toBe(false);
    expect(validDeviceName("")).toBe(false);
  });
});

describe("mqtt validation", () => {
  it("checks host, port, topic and client id", () => {
    expect(validHost("broker.local")).toBe(true);
    expect(validHost("a_b")).toBe(false);
    expect(validHost("a".repeat(65))).toBe(false);
    expect(validPort(1883)).toBe(true);
    expect(validPort(0)).toBe(false);
    expect(validPort(65536)).toBe(false);
    expect(validPort(1.5)).toBe(false);
    expect(validTopic("openebus/main")).toBe(true);
    for (const bad of ["", "a/+", "a/#", "/a", "a/", "a//b", "a".repeat(65)]) expect(validTopic(bad)).toBe(false);
    expect(validClientId("")).toBe(true);
    expect(validClientId("open-ebus_1")).toBe(true);
    expect(validClientId("a".repeat(24))).toBe(false);
    expect(validClientId("a b")).toBe(false);
  });

  it("checks a pasted CA certificate", () => {
    const b = "-----BEGIN CERTIFICATE-----";
    const e = "-----END CERTIFICATE-----";
    expect(validCaCert("")).toBe(true);
    expect(validCaCert("  \n")).toBe(true);
    expect(validCaCert(`${b}\nMIIB\n${e}\n`)).toBe(true);
    expect(validCaCert("MIIB")).toBe(false);
    expect(validCaCert(`${b}\nMIIB`)).toBe(false);
    expect(validCaCert(`${e}\nMIIB\n${b}`)).toBe(false);
    expect(validCaCert(`${b}\nA\n${e}\n${b}\nB\n${e}`)).toBe(false);
  });
});

describe("restart detection", () => {
  it("tells a restart from request jitter by the boot time (no boot id)", async () => {
    const { bootOf, restarted } = await import("./restart");
    const first = bootOf(1_000_000, 500);
    expect(restarted(null, first)).toBe(false);
    // 5 s later, uptime 5 s more, a slow answer: same boot
    expect(restarted(first, bootOf(1_005_000, 502))).toBe(false);
    // restarted 20 s later: uptime 3 s
    expect(restarted(first, bootOf(1_020_000, 3))).toBe(true);
    // restarted right after the page loaded, down for 10 s: the uptime is
    // higher than before, the boot time still moved
    const early = bootOf(1_000_000, 3);
    expect(restarted(early, bootOf(1_030_000, 10))).toBe(true);
  });

  it("uses the boot id when there is one", async () => {
    const { bootOf, restarted } = await import("./restart");
    const first = bootOf(1_000_000, 500, "aaaa");
    expect(restarted(null, first)).toBe(false);
    expect(restarted(first, bootOf(1_005_000, 505, "aaaa"))).toBe(false);
    // the same id with a boot time that jumped (a slow answer): no restart
    expect(restarted(first, bootOf(1_060_000, 505, "aaaa"))).toBe(false);
    // a restart that the boot time cannot see: 5 s later, uptime 4 s
    // (a second restart a few seconds after the first)
    const quick = bootOf(1_000_000, 4, "aaaa");
    expect(restarted(quick, bootOf(1_005_000, 4, "bbbb"))).toBe(true);
    expect(restarted(quick, bootOf(1_005_000, 9, "aaaa"))).toBe(false);
  });

  it("falls back to the boot time when one side has no id", async () => {
    const { bootOf, restarted } = await import("./restart");
    // firmware updated from one without ids to one with: the restart moved the boot time
    expect(restarted(bootOf(1_000_000, 500), bootOf(1_020_000, 3, "aaaa"))).toBe(true);
    expect(restarted(bootOf(1_000_000, 500), bootOf(1_005_000, 505, "aaaa"))).toBe(false);
    expect(restarted(bootOf(1_000_000, 500, "aaaa"), bootOf(1_020_000, 3))).toBe(true);
  });
});
