import { describe, expect, it } from "vitest";
import { crc32 } from "./crc32";
import { bytes, isMasterAddress, parseHexByte, spacedHex, uptime } from "./format";
import { MESSAGES, detectLanguage, translate } from "./i18n";
import { appendBounded, entryOf, matches } from "./monitor";
import { basicAuth, uploadResult } from "./api";
import { hrefFor, parseHash } from "./router";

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
    expect(entryOf({ type: "telegram", src: "30", dst: "03", pb: "50", sb: "23", data: "4f", rejected: true }, 1)).toMatchObject({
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
  it("basic auth with an empty user name", () => {
    expect(basicAuth("secret12")).toBe(`Basic ${btoa(":secret12")}`);
    // non-ASCII passwords are sent as UTF-8
    expect(atob(basicAuth("ä").slice(6))).toBe(":\xc3\xa4");
  });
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
