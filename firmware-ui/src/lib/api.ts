import type { DeviceSetting, LibraryType, ValuesResponse } from "./values";
/** The adapter's HTTP API (see firmware/src/http.rs). */

export interface Config {
  /** Own master address, hex. */
  address: string;
  tx_enabled: boolean;
  lockout: number;
  retries: number;
}

export type ConfigUpdate = Partial<Config>;

/** `signed_by`: names of the trusted keys that signed the running image. */
export type Signature =
  | "pending"
  | "unsigned"
  | "untrusted"
  | "invalid"
  | "mismatch"
  | "error"
  | { signed_by: string[] };

/** A Secure Boot key digest in the eFuses. */
export interface ChipKey {
  slot: number;
  /** Key id: SHA-256 of the public key, lower-case hex. */
  digest: string;
  revoked: boolean;
  /** `false`: the key block is read-protected, the digest is unknown. */
  readable: boolean;
  /** Name, if the firmware knows the key (a trusted key, or `test`). */
  name: string | null;
}

/** What the chip's eFuses say about Secure Boot (read only). */
export interface SecureBoot {
  enabled: boolean;
  keys: ChipKey[];
  /** Anti-rollback counter in the eFuses. */
  efuse_secure_version: number;
  /** Enabled and the public test key is a usable chip key. */
  test_key: boolean;
  /** Enabled: the running image carries a valid signature by a chip key; `null` if off or still checking. */
  image_signed_by_chip_key: boolean | null;
  dis_download_mode: boolean;
  security_download: boolean;
  jtag: { pad_disabled: boolean; usb_disabled: boolean; soft_disabled: boolean };
}

/** Automatic updates (`GET /api/updates`, `status.updates`). */
export interface Updates {
  auto: boolean;
  /** The channel followed. */
  channel: string;
  /** The build's channel (an empty setting means this). */
  default_channel: string;
  /** The server used (setting or build default); empty: none. */
  server: string;
  /** The server setting as stored; empty: the build's default. */
  server_setting: string;
  default_server: string;
  interval_h: number;
  /** Unix seconds if `clock` is `unix`, else seconds since boot. */
  last_check: number | null;
  clock: "unix" | "uptime";
  last_result: "up-to-date" | "available" | "installed" | "error" | null;
  last_error: string | null;
  available: { version: string; build_time: number; channel: string } | null;
  /** `checking` or `downloading` while the adapter is busy. */
  busy: "checking" | "downloading" | null;
}

export type UpdatesUpdate = Partial<Pick<Updates, "auto" | "channel" | "interval_h">> & { server?: string };

/** MQTT publishing (`GET /api/mqtt`). The password is never returned. */
export interface Mqtt {
  enabled: boolean;
  host: string;
  port: number;
  username: string;
  password_set: boolean;
  base_topic: string;
  discovery: boolean;
  discovery_prefix: string;
  client_id: string;
  tls: boolean;
  /** SHA-256 of the stored CA certificate (`AB:CD:…`); absent if none. */
  ca_fingerprint?: string;
  state: "off" | "connecting" | "connected" | "error";
  last_error?: string;
  published: number;
  /** Seconds since the connection was made. */
  connected_s?: number;
}

/** `password: ""` removes the password; leave it out to keep it. */
export type MqttUpdate = Partial<
  Pick<Mqtt, "enabled" | "host" | "port" | "username" | "base_topic" | "discovery" | "discovery_prefix" | "client_id" | "tls">
> & { password?: string; /** PEM; `""` removes the stored one, absent keeps it. */ ca_cert?: string };

export interface Status {
  firmware: {
    board: string;
    version: string;
    channel: string;
    commit: string;
    dirty: boolean;
    build: string;
    /** Unix seconds. */
    build_time: number;
    /** `secure_version` of the ESP app descriptor (anti-rollback counter). */
    secure_version: number;
    /** Boot self-check of the image in flash. */
    signature: Signature;
    secure_boot: SecureBoot;
    /** A new firmware on trial: rolled back unless healthy in time. */
    trial: { deadline_s: number; waiting_for: ("wifi" | "ebus")[] } | null;
    /** The last firmware that was rolled back to the previous one. */
    last_rollback: { build: string; reason: string } | null;
  };
  board: string;
  uptime_secs: number;
  wifi: { ssid: string | null; ip: string; rssi: number | null };
  memory: {
    heap_free: number;
    heap_total: number;
    ram_total: number;
    image_size: number | null;
    slot_size: number | null;
    flash_size: number;
  };
  config: Config;
  bus: {
    bytes: number;
    decoded: number;
    unanswered: number;
    rejected: number;
    failed: number;
    rx_errors: number;
    sent_ok: number;
    sent_failed: number;
    /** Bus signal present (stable SYNs). */
    signal: boolean;
    arbitrations: number;
    syn_missed: number;
    arbitration_delay_us: [number, number] | null;
    arbitration_target_us: [number, number];
  };
  password_set: boolean;
  /** The password sent with this request was right (or none is set). */
  authorized: boolean;
  log_port: number;
  /** The TX line rested at the transmitter-off level at boot (null: not checked). */
  tx_rest_ok: boolean | null;
  updates: Updates;
}

export class ApiError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

/** `Authorization` header for a password (HTTP Basic, empty user name). */
export function basicAuth(password: string): string {
  const bytes = new TextEncoder().encode(`:${password}`);
  let binary = "";
  for (const b of bytes) binary += String.fromCharCode(b);
  return `Basic ${btoa(binary)}`;
}

async function request<T>(method: string, path: string, password: string | null, body?: unknown): Promise<T> {
  const headers: Record<string, string> = {};
  if (password !== null) headers.Authorization = basicAuth(password);
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const response = await fetch(path, {
    method,
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  let json: unknown = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    /* not JSON */
  }
  if (!response.ok) {
    const message =
      json && typeof json === "object" && "error" in json ? String((json as { error: unknown }).error) : text;
    throw new ApiError(response.status, message || response.statusText);
  }
  return json as T;
}

export const api = {
  status: (password: string | null) => request<Status>("GET", "/api/status", password),
  login: (password: string) => request<{ ok: boolean }>("POST", "/api/login", password),
  setConfig: (password: string | null, update: ConfigUpdate) =>
    request<Config>("POST", "/api/config", password, update),
  setWifi: (password: string | null, ssid: string, wifiPassword: string) =>
    request<unknown>("POST", "/api/wifi", password, { ssid, password: wifiPassword }),
  forgetWifi: (password: string | null) => request<unknown>("POST", "/api/wifi/forget", password, {}),
  setPassword: (password: string | null, newPassword: string | null) =>
    request<unknown>("POST", "/api/password", password, { password: newPassword }),
  updates: () => request<Updates>("GET", "/api/updates", null),
  setUpdates: (password: string | null, update: UpdatesUpdate) =>
    request<Updates>("POST", "/api/updates", password, update),
  checkUpdates: (password: string | null) => request<Updates>("POST", "/api/updates/check", password, {}),
  installUpdates: (password: string | null) => request<unknown>("POST", "/api/updates/install", password, {}),
  mqtt: (password: string | null) => request<Mqtt>("GET", "/api/mqtt", password),
  setMqtt: (password: string | null, update: MqttUpdate) => request<Mqtt>("POST", "/api/mqtt", password, update),
  reboot: (password: string | null) => request<unknown>("POST", "/api/reboot", password, {}),
  values: (lang: string) => request<ValuesResponse>("GET", `/api/values?lang=${encodeURIComponent(lang)}`, null),
  library: () => request<{ types: LibraryType[] }>("GET", "/api/library", null),
  devices: () => request<DeviceSetting[]>("GET", "/api/devices", null),
  setDevices: (password: string | null, devices: DeviceSetting[]) =>
    request<DeviceSetting[]>("POST", "/api/devices", password, devices),
};

/** The final line of the upload's streamed answer: `DONE:..` or `ERROR:..`. */
export function uploadResult(text: string): { ok: boolean; message: string } {
  const last = text.trim().split("\n").pop() ?? "";
  if (last.startsWith("DONE:")) return { ok: true, message: last.slice(5) };
  if (last.startsWith("ERROR:")) return { ok: false, message: last.slice(6) };
  return { ok: false, message: last || "no answer" };
}

/** Uploads a firmware image (`POST /update`), reporting the bytes sent. */
export function upload(
  image: Uint8Array,
  crc: number,
  password: string | null,
  onProgress: (sent: number, total: number) => void,
  skipSignature = false,
): Promise<{ ok: boolean; message: string }> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open("POST", `/update?size=${image.length}&crc=${crc}${skipSignature ? "&signature=skip" : ""}`);
    xhr.setRequestHeader("Content-Type", "application/octet-stream");
    if (password !== null) xhr.setRequestHeader("Authorization", basicAuth(password));
    xhr.upload.onprogress = (e) => onProgress(e.loaded, e.total || image.length);
    xhr.onload = () => {
      if (xhr.status === 401) reject(new ApiError(401, "login required"));
      else resolve(uploadResult(xhr.responseText));
    };
    xhr.onerror = () => reject(new ApiError(0, "connection lost"));
    xhr.send(new Blob([image as BlobPart]));
  });
}
