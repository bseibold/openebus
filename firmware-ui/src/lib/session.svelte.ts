/** Login state: the password, kept for this browser tab only. */
import { api, ApiError } from "./api";

const KEY = "openebus.password";

function load(): string | null {
  try {
    return sessionStorage.getItem(KEY);
  } catch {
    return null;
  }
}

class Session {
  /** The password the user entered (checked), or null. */
  password = $state<string | null>(load());

  /** Checks and remembers `password`; false if wrong. */
  async login(password: string): Promise<boolean> {
    try {
      await api.login(password);
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) return false;
      throw e;
    }
    this.remember(password);
    return true;
  }

  remember(password: string | null) {
    this.password = password;
    try {
      if (password === null) sessionStorage.removeItem(KEY);
      else sessionStorage.setItem(KEY, password);
    } catch {
      /* storage unavailable: kept until reload */
    }
  }

  logout() {
    this.remember(null);
  }
}

export const session = new Session();
