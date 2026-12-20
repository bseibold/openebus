/** The adapter's status, polled; notices restarts and a new firmware. */
import { untrack } from "svelte";
import { SvelteSet } from "svelte/reactivity";
import { api, type Status } from "./api";
import { bootOf, restarted as isRestart, type Boot } from "./restart";

const INTERVAL_MS = 5000;

class Device {
  status = $state<Status | null>(null);
  error = $state<string | null>(null);
  /** Restarts of the adapter seen while the page is open. */
  boots = $state(0);
  /** The adapter runs another firmware than when the page was loaded: this page's code is old. */
  newFirmware = $state(false);
  /** Forms with unsaved changes (see `trackDirty`). */
  private dirty = new SvelteSet<string>();
  private timer: ReturnType<typeof setInterval> | null = null;
  private boot: Boot | null = null;
  private build: string | null = null;

  async refresh() {
    try {
      const status = await api.status();
      this.status = status;
      this.error = null;
      const boot = bootOf(Date.now(), status.uptime_secs, status.boot_id);
      const build = `${status.firmware.version} ${status.firmware.build}`;
      const restarted = isRestart(this.boot, boot);
      this.boot = boot;
      if (this.build === null) this.build = build;
      else if (build !== this.build) this.newFirmware = true;
      // after the status, so who reacts to a restart sees the new one
      if (restarted) this.boots++;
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

  /** Some form has unsaved changes. */
  get editing(): boolean {
    return this.dirty.size > 0;
  }

  setDirty(key: string, dirty: boolean) {
    untrack(() => {
      if (dirty) this.dirty.add(key);
      else this.dirty.delete(key);
    });
  }

  /** Changes need a login. */
  get locked(): boolean {
    return !!this.status?.password_set && !this.status.authorized;
  }
}

export const device = new Device();
