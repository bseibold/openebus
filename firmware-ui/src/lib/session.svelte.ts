/**
 * Login: challenge-response with a session cookie set by the adapter. No password is
 * stored anywhere; the session itself comes from the status (`device.status.session`).
 */
import { api, ApiError, type LoginChallenge } from "./api";
import { derive, hex, loginProof, unhex } from "./auth";
import { device } from "./device.svelte";

/** The password of earlier versions was kept here: remove it for users upgrading. */
try {
  sessionStorage.removeItem("openebus.password");
} catch {
  /* storage unavailable */
}

/** The key of `password` for a challenge (slow: yields while working). */
export async function keyFor(password: string, c: LoginChallenge): Promise<Uint8Array> {
  const salt = unhex(c.salt);
  if (!salt) throw new Error("bad challenge");
  return derive(c.scheme, password, salt, c.iterations);
}

/** A login proof for `password` from a fresh challenge. */
export async function proofFor(password: string): Promise<{ nonce: string; proof: string }> {
  const c = await api.challenge();
  const key = await keyFor(password, c);
  const nonce = unhex(c.nonce);
  if (!nonce) throw new Error("bad challenge");
  return { nonce: c.nonce, proof: hex(loginProof(key, nonce)) };
}

class Session {
  /** True while a key is being derived. */
  busy = $state(false);

  /** Logs in with `password`; false if wrong. */
  async login(password: string): Promise<boolean> {
    this.busy = true;
    try {
      const { nonce, proof } = await proofFor(password);
      await api.login(nonce, proof);
      return true;
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return false;
      throw e;
    } finally {
      this.busy = false;
    }
  }

  async logout() {
    try {
      await api.logout();
    } finally {
      await device.refresh();
    }
  }
}

export const session = new Session();
