import type { DeviceSetting, LibraryType, ValuesResponse } from "./values";
/** The adapter's HTTP API (see firmware/src/http.rs). */

/** What a firmware time is: the commit time, or the time of a build with uncommitted changes. */
export type TimeKind = "commit" | "build";

/** Bin i: delays in start_us + i·width_us … start_us + (i+1)·width_us. */
/** Failed sends by reason (the final error after retries). */
export type SendFailures = {
  arbitration_lost: number;
  access_timeout: number;
  collision: number;
  echo_timeout: number;
  no_ack: number;
  nak: number;
  invalid_ack: number;
  no_response: number;
  invalid_response: number;
  response_crc: number;
};
export type Histogram = { start_us: number; width_us: number; counts: number[]; below: number; above: number };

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
  "pending" | "unsigned" | "untrusted" | "invalid" | "mismatch" | "error" | { signed_by: string[] };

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
  /** `time_kind`: what `build_time` is: the commit time, or the build time of a build with uncommitted changes. */
  available: { version: string; build_time: number; time_kind: TimeKind; channel: string } | null;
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
  Pick<
    Mqtt,
    "enabled" | "host" | "port" | "username" | "base_topic" | "discovery" | "discovery_prefix" | "client_id" | "tls"
  >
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
    time_kind: TimeKind;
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
  /** Random per boot, differs after every restart (not in older firmware). */
  boot_id?: string;
  wifi: { ssid: string | null; ip: string; rssi: number | null };
  memory: {
    heap_free: number;
    heap_total: number;
    /** Heap bytes in use at most since boot. */
    heap_peak: number;
    /** Main stack: size and bytes used at most since boot. */
    stack_total: number;
    stack_peak: number;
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
    /** Received bytes dropped (the driver's input queue was full). */
    rx_dropped: number;
    /** Telegrams the decoder missed. */
    decoder_missed: number;
    /** Events API clients missed (summed). */
    api_missed: number;
    sent_ok: number;
    sent_failed: number;
    /** sent_failed by reason; absent on older firmware. */
    send_failures?: SendFailures;
    /** Lost arbitration rounds (retries included); absent on older firmware. */
    arbitration_lost_rounds?: number;
    arbitration_unseen_rounds?: number;
    /** Bus signal present (stable SYNs). */
    signal: boolean;
    arbitrations: number;
    syn_missed: number;
    arbitration_delay_us: [number, number] | null;
    arbitration_target_us: [number, number];
    /** Bin i: delays in start_us + i·width_us … start_us + (i+1)·width_us. */
    /** When the own address's echo started (µs after the SYN's start edge). */
    arbitration_histogram: Histogram;
    /** When the address was written; absent on older firmware. */
    arbitration_write_histogram?: Histogram;
    /** When the receive interrupt handled the SYN; absent on older firmware. */
    arbitration_entry_histogram?: Histogram;
    /** When other masters started a telegram after a SYN; absent on older firmware. */
    arbitration_others_histogram?: Histogram;
  };
  password_set: boolean;
  /** This request may change settings (an active session, or no password set). */
  authorized: boolean;
  /** This request's own session; `pending`: a button login not yet confirmed. */
  session: { via: "password" | "button"; pending: boolean; expires_s: number } | null;
  /** HTTP Basic and plain passwords are accepted. */
  allow_plain: boolean;
  /** Seconds another device's button login still waits for the press. */
  button_pending_s: number | null;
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

export class WaitError extends ApiError {
  constructor(
    message: string,
    readonly wait_s: number,
  ) {
    super(409, message);
  }
}

/** The owner's signing keys (`GET /api/owner-keys`). */
export interface OwnerKeys {
  slots: number;
  /** Names of the keys built into the firmware. */
  builtin: string[];
  keys: { slot: number; id: string; name: string }[];
}

/** Device definitions on the adapter (`GET /api/definitions`). */
export interface Definitions {
  /** false: no `defs` partition (old partition table). */
  available: boolean;
  installed: { name: string; title: string; slot: number; bytes: number; digest: string }[];
  /** Bound device types that are not installed. */
  missing: string[];
  /** The last download error per type. */
  problems: { name: string; error: string }[];
  free: number;
  size: number;
}

/** A login challenge (`GET /api/login/challenge`). */
export interface LoginChallenge {
  scheme: "pbkdf2" | "sha256i";
  iterations: number;
  salt: string;
  nonce: string;
}

/** Requests carry the session cookie (same origin) and no password. */
async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = {};
  const raw = body instanceof Uint8Array;
  if (body !== undefined) headers["Content-Type"] = raw ? "application/octet-stream" : "application/json";
  const response = await fetch(path, {
    method,
    headers,
    credentials: "same-origin",
    body: body === undefined ? undefined : raw ? new Blob([body as BlobPart]) : JSON.stringify(body),
  });
  const text = await response.text();
  let json: unknown = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    /* not JSON */
  }
  if (!response.ok) {
    const obj = json && typeof json === "object" ? (json as { error?: unknown; wait_s?: unknown }) : null;
    const message = obj && "error" in obj ? String(obj.error) : text;
    if (obj && typeof obj.wait_s === "number") throw new WaitError(message || response.statusText, obj.wait_s);
    throw new ApiError(response.status, message || response.statusText);
  }
  return json as T;
}

export const api = {
  status: () => request<Status>("GET", "/api/status"),
  challenge: () => request<LoginChallenge>("GET", "/api/login/challenge"),
  login: (nonce: string, proof: string) => request<{ ok: boolean }>("POST", "/api/login", { nonce, proof }),
  /** Starts a button login; throws `WaitError` (409) while another one waits. */
  buttonLogin: () => request<{ ok: boolean; pending_s: number }>("POST", "/api/login/button", {}),
  logout: () => request<unknown>("POST", "/api/logout", {}),
  setConfig: (update: ConfigUpdate) => request<Config>("POST", "/api/config", update),
  setWifi: (ssid: string, wifiPassword: string) =>
    request<unknown>("POST", "/api/wifi", { ssid, password: wifiPassword }),
  forgetWifi: () => request<unknown>("POST", "/api/wifi/forget", {}),
  changePassword: (change: { nonce: string; iterations: number; salt: string; key: string; mac: string }) =>
    request<unknown>("POST", "/api/password", { change }),
  /** The new key unprotected (first password, or a button session). */
  setKey: (key: { iterations: number; salt: string; key: string }) =>
    request<unknown>("POST", "/api/password", { key }),
  removePassword: (proof?: { nonce: string; proof: string }) =>
    request<unknown>("POST", "/api/password", { remove: proof ?? {} }),
  setAllowPlain: (allow_plain: boolean) => request<unknown>("POST", "/api/password", { allow_plain }),
  updates: () => request<Updates>("GET", "/api/updates"),
  setUpdates: (update: UpdatesUpdate) => request<Updates>("POST", "/api/updates", update),
  checkUpdates: () => request<Updates>("POST", "/api/updates/check", {}),
  installUpdates: () => request<unknown>("POST", "/api/updates/install", {}),
  mqtt: () => request<Mqtt>("GET", "/api/mqtt"),
  setMqtt: (update: MqttUpdate) => request<Mqtt>("POST", "/api/mqtt", update),
  reboot: () => request<unknown>("POST", "/api/reboot", {}),
  ownerKeys: () => request<OwnerKeys>("GET", "/api/owner-keys"),
  /** Returns after the press of the adapter's button (or fails after 60 s). */
  addOwnerKey: (id: string, name: string) =>
    request<{ ok: boolean; slot: number }>("POST", "/api/owner-keys", { add: { id, name } }),
  removeOwnerKey: (slot: number) => request<unknown>("POST", "/api/owner-keys", { remove: slot }),
  dismissRollback: () => request<unknown>("POST", "/api/rollback/dismiss", {}),
  factoryReset: (keepWifi: boolean) => request<unknown>("POST", "/api/factory-reset", { keep_wifi: keepWifi }),
  values: (lang: string) => request<ValuesResponse>("GET", `/api/values?lang=${encodeURIComponent(lang)}`),
  /** catalog: false while the update server's list of types is unknown (absent on older firmware). */
  library: () => request<{ types: LibraryType[]; catalog?: boolean }>("GET", "/api/library"),
  devices: () => request<DeviceSetting[]>("GET", "/api/devices"),
  definitions: () => request<Definitions>("GET", "/api/definitions"),
  /** Installs a definition file (signed or not). */
  uploadDefinition: (file: Uint8Array) =>
    request<{ ok: boolean; name: string; bytes?: number; unchanged?: boolean }>("POST", "/api/definitions", file),
  /** Fetches these types from the update server (in the background). */
  downloadDefinitions: (types: string[]) => request<unknown>("POST", "/api/definitions/download", { types }),
  removeDefinition: (type: string) => request<unknown>("POST", "/api/definitions/remove", { type }),
  setDevices: (devices: DeviceSetting[]) => request<DeviceSetting[]>("POST", "/api/devices", devices),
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
  onProgress: (sent: number, total: number) => void,
  skipSignature = false,
  onConfirm?: () => void,
): Promise<{ ok: boolean; message: string }> {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open("POST", `/update?size=${image.length}&crc=${crc}${skipSignature ? "&signature=skip" : ""}`);
    xhr.setRequestHeader("Content-Type", "application/octet-stream");
    xhr.upload.onprogress = (e) => onProgress(e.loaded, e.total || image.length);
    // `CONFIRM:` in the streamed answer: the adapter waits for its button
    let confirming = false;
    xhr.onprogress = () => {
      if (!confirming && /(^|\n)CONFIRM:/.test(xhr.responseText)) {
        confirming = true;
        onConfirm?.();
      }
    };
    xhr.onload = () => {
      if (xhr.status === 401) reject(new ApiError(401, "login required"));
      else resolve(uploadResult(xhr.responseText));
    };
    xhr.onerror = () => reject(new ApiError(0, "connection lost"));
    xhr.send(new Blob([image as BlobPart]));
  });
}
