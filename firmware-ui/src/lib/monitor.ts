/** Bus monitor entries from the WebSocket API, pure part (tested). */

export interface Entry {
  /** Arrival time in the browser (ms since the epoch). */
  time: number;
  kind: "telegram" | "error";
  src?: string;
  dst?: string;
  pb?: string;
  sb?: string;
  data?: string;
  response?: string | null;
  unanswered?: boolean;
  rejected?: boolean;
  error?: string;
  /** Raw bytes of a bus error (hex). */
  raw?: string;
}

/** The entry for a message from the device, or null for other messages. */
export function entryOf(message: unknown, time: number): Entry | null {
  if (!message || typeof message !== "object") return null;
  const m = message as Record<string, unknown>;
  if (m.type === "telegram") {
    return {
      time,
      kind: "telegram",
      src: String(m.src),
      dst: String(m.dst),
      pb: String(m.pb),
      sb: String(m.sb),
      data: String(m.data ?? ""),
      response: typeof m.response === "string" ? m.response : null,
      unanswered: m.unanswered === true,
      rejected: m.rejected === true,
    };
  }
  if (m.type === "bus_error") {
    return { time, kind: "error", error: String(m.error), raw: typeof m.raw === "string" ? m.raw : undefined };
  }
  return null;
}

export interface Filter {
  /** Address (hex) as source or destination. */
  address: string;
  /** Command `PBSB` (hex), prefix match. */
  command: string;
}

export function matches(e: Entry, f: Filter): boolean {
  const address = f.address.trim().toLowerCase();
  const command = f.command.trim().toLowerCase().replace(/\s/g, "");
  if (address && e.src !== address && e.dst !== address) return false;
  if (command && !`${e.pb ?? ""}${e.sb ?? ""}`.startsWith(command)) return false;
  return true;
}

/** `list` with `item` appended, keeping the last `max` items (new array). */
export function appendBounded<T>(list: T[], item: T, max: number): T[] {
  const out = list.length >= max ? list.slice(list.length - max + 1) : [...list];
  out.push(item);
  return out;
}
