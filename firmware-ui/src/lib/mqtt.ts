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

/** Empty (keep the stored one) or a PEM text with exactly one BEGIN and one END line, in order. */
export function validCaCert(pem: string): boolean {
  if (pem.trim() === "") return true;
  const begin = pem.match(/-----BEGIN CERTIFICATE-----/g) ?? [];
  const end = pem.match(/-----END CERTIFICATE-----/g) ?? [];
  if (begin.length !== 1 || end.length !== 1) return false;
  return pem.indexOf("-----BEGIN CERTIFICATE-----") < pem.indexOf("-----END CERTIFICATE-----");
}
