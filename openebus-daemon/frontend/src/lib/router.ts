/** Tiny hash router, pure part (tested). The reactive part is router.svelte.ts. */
export const ROUTES = ["overview", "monitor", "send", "system"] as const;
export type RouteName = (typeof ROUTES)[number];

export interface Route {
  name: RouteName;
  /** Optional sub-path segment, e.g. a device in `#/overview/heatpump`. */
  param: string | null;
  /** False if the hash did not match a known route (falls back to overview). */
  known: boolean;
}

export function parseHash(hash: string): Route {
  const path = hash.replace(/^#\/?/, "").split("?")[0] ?? "";
  const [first, second] = path.split("/").filter((s) => s.length > 0);
  if (first === undefined) return { name: "overview", param: null, known: true };
  const name = ROUTES.find((r) => r === first);
  if (!name) return { name: "overview", param: null, known: false };
  let param: string | null = null;
  if (second !== undefined) {
    try {
      param = decodeURIComponent(second);
    } catch {
      param = second;
    }
  }
  return { name, param, known: true };
}

export function hrefFor(name: RouteName, param?: string | null): string {
  if (name === "overview" && !param) return "#/";
  return param ? `#/${name}/${encodeURIComponent(param)}` : `#/${name}`;
}
