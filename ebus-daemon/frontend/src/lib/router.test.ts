import { describe, expect, it } from "vitest";
import { hrefFor, parseHash } from "./router";

describe("router", () => {
  it("maps the empty hash to the overview", () => {
    for (const h of ["", "#", "#/", "#//"]) expect(parseHash(h)).toEqual({ name: "overview", param: null, known: true });
  });

  it("parses known routes and falls back for unknown ones", () => {
    expect(parseHash("#/monitor").name).toBe("monitor");
    expect(parseHash("#send").name).toBe("send");
    expect(parseHash("#/nope")).toEqual({ name: "overview", param: null, known: false });
  });

  it("builds hrefs that parse back", () => {
    expect(hrefFor("overview")).toBe("#/");
    expect(parseHash(hrefFor("system")).name).toBe("system");
    expect(parseHash(hrefFor("overview", "heat pump")).param).toBe("heat pump");
  });
});
