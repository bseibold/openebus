/** Validation of the MQTT settings, as the adapter checks them (pure, tested). */

export function validHost(host: string): boolean {
  return host.length <= 64 && /^[A-Za-z0-9.-]*$/.test(host);
}

export function validPort(port: number): boolean {
  return Number.isInteger(port) && port >= 1 && port <= 65535;
}

/** A topic prefix: 1..64 chars, no wildcards, no leading/trailing `/`, no empty level. */
export function validTopic(topic: string): boolean {
  if (topic.length < 1 || topic.length > 64) return false;
  if (/[+#]/.test(topic)) return false;
  return topic.split("/").every((level) => level.length > 0);
}

/** Empty (automatic) or 1..23 of `[A-Za-z0-9_-]`. */
export function validClientId(id: string): boolean {
  return /^[A-Za-z0-9_-]{0,23}$/.test(id);
}
