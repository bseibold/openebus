/** Tiny hash router, pure part (tested). The reactive part is router.svelte.ts. */
export const ROUTES = ["status", "values", "monitor", "settings", "update"] as const;
export type RouteName = (typeof ROUTES)[number];

export interface Route {
  name: RouteName;
  /** False if the hash did not match a known route (falls back to status). */
  known: boolean;
}

export function parseHash(hash: string): Route {
  const first = hash.replace(/^#\/?/, "").split(/[/?]/)[0] ?? "";
  if (first === "") return { name: "status", known: true };
  const name = ROUTES.find((r) => r === first);
  return name ? { name, known: true } : { name: "status", known: false };
}

export function hrefFor(name: RouteName): string {
  return name === "status" ? "#/" : `#/${name}`;
}
