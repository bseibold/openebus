/**
 * Password login without sending the password: the same definitions as
 * `openebus-api/src/auth.rs` (Rust), with the same test vectors.
 *
 * The UI is served over plain http://, which is not a secure context, so
 * `crypto.subtle` is unavailable: SHA-256, HMAC and PBKDF2 are implemented here.
 */

export const DEFAULT_ITERATIONS = 10_000;
export const SALT_LEN = 16;

export type Scheme = "pbkdf2" | "sha256i";

export interface Challenge {
  scheme: Scheme;
  iterations: number;
  salt: string;
  nonce: string;
}

const K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
  0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
  0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
  0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
  0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
  0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
  0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
  0xc67178f2,
]);

const INIT = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];

const W = new Uint32Array(64);

/** One compression: `state` (8 words) absorbs the 16 big-endian words `block`. */
function compress(state: Uint32Array, block: Uint32Array): void {
  for (let i = 0; i < 16; i++) W[i] = block[i]!;
  for (let i = 16; i < 64; i++) {
    const a = W[i - 15]!;
    const b = W[i - 2]!;
    const s0 = ((a >>> 7) | (a << 25)) ^ ((a >>> 18) | (a << 14)) ^ (a >>> 3);
    const s1 = ((b >>> 17) | (b << 15)) ^ ((b >>> 19) | (b << 13)) ^ (b >>> 10);
    W[i] = (W[i - 16]! + s0 + W[i - 7]! + s1) | 0;
  }
  let a = state[0]!,
    b = state[1]!,
    c = state[2]!,
    d = state[3]!;
  let e = state[4]!,
    f = state[5]!,
    g = state[6]!,
    h = state[7]!;
  for (let i = 0; i < 64; i++) {
    const S1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7));
    const ch = (e & f) ^ (~e & g);
    const t1 = (h + S1 + ch + K[i]! + W[i]!) | 0;
    const S0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10));
    const maj = (a & b) ^ (a & c) ^ (b & c);
    const t2 = (S0 + maj) | 0;
    h = g;
    g = f;
    f = e;
    e = (d + t1) | 0;
    d = c;
    c = b;
    b = a;
    a = (t1 + t2) | 0;
  }
  state[0] = (state[0]! + a) | 0;
  state[1] = (state[1]! + b) | 0;
  state[2] = (state[2]! + c) | 0;
  state[3] = (state[3]! + d) | 0;
  state[4] = (state[4]! + e) | 0;
  state[5] = (state[5]! + f) | 0;
  state[6] = (state[6]! + g) | 0;
  state[7] = (state[7]! + h) | 0;
}

/** Incremental SHA-256. */
export class Sha256 {
  private state = new Uint32Array(INIT);
  private buf = new Uint8Array(64);
  private words = new Uint32Array(16);
  private fill = 0;
  private total = 0;

  clone(): Sha256 {
    const c = new Sha256();
    c.state.set(this.state);
    c.buf.set(this.buf);
    c.fill = this.fill;
    c.total = this.total;
    return c;
  }

  private block() {
    const b = this.buf;
    for (let i = 0; i < 16; i++) {
      this.words[i] = (b[4 * i]! << 24) | (b[4 * i + 1]! << 16) | (b[4 * i + 2]! << 8) | b[4 * i + 3]!;
    }
    compress(this.state, this.words);
    this.fill = 0;
  }

  update(data: Uint8Array): this {
    this.total += data.length;
    for (let i = 0; i < data.length; i++) {
      this.buf[this.fill++] = data[i]!;
      if (this.fill === 64) this.block();
    }
    return this;
  }

  /** The digest; the object must not be used afterwards. */
  digest(): Uint8Array {
    const bits = this.total * 8;
    this.buf[this.fill++] = 0x80;
    if (this.fill > 56) {
      this.buf.fill(0, this.fill);
      this.block();
    }
    this.buf.fill(0, this.fill);
    const hi = Math.floor(bits / 0x100000000);
    const lo = bits >>> 0;
    for (let i = 0; i < 4; i++) {
      this.buf[56 + i] = (hi >>> (24 - 8 * i)) & 255;
      this.buf[60 + i] = (lo >>> (24 - 8 * i)) & 255;
    }
    this.block();
    const out = new Uint8Array(32);
    for (let i = 0; i < 8; i++) {
      const w = this.state[i]!;
      out[4 * i] = w >>> 24;
      out[4 * i + 1] = (w >>> 16) & 255;
      out[4 * i + 2] = (w >>> 8) & 255;
      out[4 * i + 3] = w & 255;
    }
    return out;
  }

  /** Midstate after exactly one 64-byte block (for HMAC pads). */
  midstate(): Uint32Array {
    return new Uint32Array(this.state);
  }
}

export function sha256(...parts: Uint8Array[]): Uint8Array {
  const h = new Sha256();
  for (const p of parts) h.update(p);
  return h.digest();
}

export function concat(...parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

const utf8 = (s: string) => new TextEncoder().encode(s);

/** HMAC-SHA256 with the key's pads precomputed, for many messages. */
export class Hmac {
  private inner: Sha256;
  private outer: Sha256;

  constructor(key: Uint8Array) {
    const block = new Uint8Array(64);
    if (key.length > 64) block.set(sha256(key));
    else block.set(key);
    const pad = (byte: number) => new Sha256().update(block.map((b) => b ^ byte));
    this.inner = pad(0x36);
    this.outer = pad(0x5c);
  }

  /** The MAC of the concatenation of `parts`. */
  mac(...parts: Uint8Array[]): Uint8Array {
    const inner = this.inner.clone();
    for (const p of parts) inner.update(p);
    return this.outer.clone().update(inner.digest()).digest();
  }

  /** Pad midstates, for the fast PBKDF2 loop. */
  states(): [Uint32Array, Uint32Array] {
    return [this.inner.midstate(), this.outer.midstate()];
  }
}

export function hmac(key: Uint8Array, ...parts: Uint8Array[]): Uint8Array {
  return new Hmac(key).mac(...parts);
}

function wordsOf(bytes: Uint8Array): Uint32Array {
  const w = new Uint32Array(bytes.length / 4);
  for (let i = 0; i < w.length; i++) {
    w[i] = (bytes[4 * i]! << 24) | (bytes[4 * i + 1]! << 16) | (bytes[4 * i + 2]! << 8) | bytes[4 * i + 3]!;
  }
  return w;
}

function bytesOf(w: Uint32Array): Uint8Array {
  const out = new Uint8Array(w.length * 4);
  for (let i = 0; i < w.length; i++) {
    out[4 * i] = w[i]! >>> 24;
    out[4 * i + 1] = (w[i]! >>> 16) & 255;
    out[4 * i + 2] = (w[i]! >>> 8) & 255;
    out[4 * i + 3] = w[i]! & 255;
  }
  return out;
}

/** PBKDF2-HMAC-SHA256, 32-byte result (one block), computed in steps. */
export class Pbkdf2 {
  private inner: Uint32Array;
  private outer: Uint32Array;
  private u: Uint32Array;
  private t: Uint32Array;
  private remaining: number;
  private block = new Uint32Array(16);
  private tmp = new Uint32Array(8);

  constructor(password: Uint8Array, salt: Uint8Array, iterations: number) {
    const hm = new Hmac(password);
    [this.inner, this.outer] = hm.states();
    this.u = wordsOf(hm.mac(salt, new Uint8Array([0, 0, 0, 1])));
    this.t = new Uint32Array(this.u);
    this.remaining = Math.max(0, iterations - 1);
  }

  /** Runs up to `n` iterations; the key once all are done. */
  step(n: number): Uint8Array | null {
    n = Math.min(n, this.remaining);
    const { block, tmp, u, t } = this;
    for (let k = 0; k < n; k++) {
      // inner: (ipad block already absorbed) u ‖ 0x80 ‖ zeros ‖ length 96 bytes
      block.set(u);
      block[8] = 0x80000000;
      block.fill(0, 9, 15);
      block[15] = (64 + 32) * 8;
      tmp.set(this.inner);
      compress(tmp, block);
      // outer
      block.set(tmp);
      block[8] = 0x80000000;
      block.fill(0, 9, 15);
      block[15] = (64 + 32) * 8;
      u.set(this.outer);
      compress(u, block);
      for (let i = 0; i < 8; i++) t[i] = t[i]! ^ u[i]!;
    }
    this.remaining -= n;
    return this.remaining === 0 ? bytesOf(t) : null;
  }
}

/** The legacy scheme: `h1 = SHA256(salt ‖ password)`, `hᵢ = SHA256(hᵢ₋₁ ‖ salt ‖ password)`. */
export function sha256i(salt: Uint8Array, password: string, iterations: number): Uint8Array {
  const pw = utf8(password);
  let hash = sha256(salt, pw);
  for (let i = 1; i < iterations; i++) hash = sha256(hash, salt, pw);
  return hash;
}

const tick = () => new Promise<void>((r) => setTimeout(r));

/** PBKDF2 in chunks of `chunk` iterations, yielding to the event loop in between. */
export async function pbkdf2(
  password: string,
  salt: Uint8Array,
  iterations: number,
  chunk = 2000,
  onProgress?: (done: number) => void,
): Promise<Uint8Array> {
  const p = new Pbkdf2(utf8(password), salt, iterations);
  let done = 0;
  for (;;) {
    const key = p.step(chunk);
    if (key) return key;
    done += chunk;
    onProgress?.(done);
    await tick();
  }
}

/** The key of `password` for `scheme` (asynchronous: yields while working). */
export async function derive(
  scheme: Scheme,
  password: string,
  salt: Uint8Array,
  iterations: number,
): Promise<Uint8Array> {
  if (scheme === "pbkdf2") return pbkdf2(password, salt, iterations);
  // legacy: in chunks too
  const pw = utf8(password);
  let hash = sha256(salt, pw);
  for (let i = 1; i < iterations; i++) {
    hash = sha256(hash, salt, pw);
    if (i % 2000 === 0) await tick();
  }
  return hash;
}

/** The login proof: `HMAC(K, "openebus-login" ‖ nonce)`. */
export function loginProof(key: Uint8Array, nonce: Uint8Array): Uint8Array {
  return hmac(key, utf8("openebus-login"), nonce);
}

/** The new key encrypted for a password change: `new ⊕ HMAC(old, "openebus-key" ‖ nonce)`. */
export function sealKey(old: Uint8Array, nonce: Uint8Array, key: Uint8Array): Uint8Array {
  const stream = hmac(old, utf8("openebus-key"), nonce);
  return key.map((b, i) => b ^ stream[i]!);
}

export function u32be(n: number): Uint8Array {
  return new Uint8Array([(n >>> 24) & 255, (n >>> 16) & 255, (n >>> 8) & 255, n & 255]);
}

/** `HMAC(old, "openebus-change" ‖ nonce ‖ iterations (u32 BE) ‖ salt ‖ sealed key)`. */
export function changeMac(
  old: Uint8Array,
  nonce: Uint8Array,
  iterations: number,
  salt: Uint8Array,
  sealed: Uint8Array,
): Uint8Array {
  return hmac(old, utf8("openebus-change"), nonce, u32be(iterations), salt, sealed);
}

export function hex(bytes: Uint8Array): string {
  let s = "";
  for (const b of bytes) s += (b >> 4).toString(16) + (b & 15).toString(16);
  return s;
}

/** Bytes of a hex string (either case); null if malformed. */
export function unhex(s: string): Uint8Array | null {
  if (s.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(s)) return null;
  const out = new Uint8Array(s.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(s.slice(2 * i, 2 * i + 2), 16);
  return out;
}

export function randomBytes(n: number): Uint8Array {
  return crypto.getRandomValues(new Uint8Array(n));
}

/** Rules for a new password (as `openebus-device` `auth::validate`). */
export type PasswordError = "short" | "long" | "control";
export const MIN_PASSWORD_LEN = 8;
export const MAX_PASSWORD_LEN = 64;

export function validatePassword(password: string): PasswordError | null {
  const chars = Array.from(password);
  if (chars.length < MIN_PASSWORD_LEN) return "short";
  if (chars.length > MAX_PASSWORD_LEN) return "long";
  // char::is_control: Unicode category Cc
  if (/\p{Cc}/u.test(password)) return "control";
  return null;
}
