/** The adapter's status, polled. */
import { api, type Status } from "./api";
import { session } from "./session.svelte";

const INTERVAL_MS = 5000;

class Device {
  status = $state<Status | null>(null);
  error = $state<string | null>(null);
  private timer: ReturnType<typeof setInterval> | null = null;

  async refresh() {
    try {
      this.status = await api.status(session.password);
      this.error = null;
      // a stored password that no longer works (changed elsewhere)
      if (session.password !== null && this.status.password_set && !this.status.authorized) session.logout();
    } catch (e) {
      this.error = e instanceof Error ? e.message : String(e);
    }
  }

  start() {
    void this.refresh();
    this.timer = setInterval(() => void this.refresh(), INTERVAL_MS);
  }

  stop() {
    if (this.timer) clearInterval(this.timer);
  }

  /** Changes need a login. */
  get locked(): boolean {
    return !!this.status?.password_set && !this.status.authorized;
  }
}

export const device = new Device();
