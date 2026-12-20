/** Telling a restart of the adapter from request jitter (pure part, tested). */

/** A boot time this far from the last one is a restart. */
export const RESTART_SLACK_S = 15;

/** The adapter's boot time in client seconds, from its uptime. */
export function bootTime(nowMs: number, uptimeSecs: number): number {
  return nowMs / 1000 - uptimeSecs;
}

/** What identifies one boot of the adapter: its random id (newer firmware) and its boot time. */
export interface Boot {
  id: string | null;
  at: number;
}

/** The boot of the adapter as one status answer shows it (`id`: the status' `boot_id`, if it has one). */
export function bootOf(nowMs: number, uptimeSecs: number, id?: string | null): Boot {
  return { id: id ?? null, at: bootTime(nowMs, uptimeSecs) };
}

/**
 * The adapter restarted between the two answers: its boot id changed, or, when either answer has no
 * id (older firmware), its boot time moved. The id also catches two restarts less than the slack apart.
 */
export function restarted(previous: Boot | null, current: Boot): boolean {
  if (previous === null) return false;
  if (previous.id !== null && current.id !== null) return previous.id !== current.id;
  return Math.abs(current.at - previous.at) > RESTART_SLACK_S;
}
