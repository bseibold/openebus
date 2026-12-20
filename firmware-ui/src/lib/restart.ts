/** Telling a restart of the adapter from request jitter (pure part, tested). */

/** A boot time this far from the last one is a restart. */
export const RESTART_SLACK_S = 15;

/** The adapter's boot time in client seconds, from its uptime. */
export function bootTime(nowMs: number, uptimeSecs: number): number {
  return nowMs / 1000 - uptimeSecs;
}

/** The boot time moved: the adapter restarted between the two answers. */
export function restarted(previous: number | null, current: number): boolean {
  return previous !== null && Math.abs(current - previous) > RESTART_SLACK_S;
}
