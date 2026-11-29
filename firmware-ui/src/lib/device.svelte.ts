/** The adapter's status, polled. */
import { api, type Status } from "./api";

const INTERVAL_MS = 5000;

class Device {
  status = $state<Status | null>(null);
  error = $state<string | null>(null);
  private timer: ReturnType<typeof setInterval> | null = null;

  async refresh() {
    try {
      this.status = await api.status();
      this.error = null;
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
