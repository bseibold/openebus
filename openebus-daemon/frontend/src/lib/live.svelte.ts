/** Live data of the daemon: loaded once, then kept current by the event stream. */
import { HttpApi, type StreamState } from "./api/http";
import type { CategoryInfo, DeviceValues, Identity, Status, TelegramInfo } from "./api/types";
import { appendBounded, applyTelegram, countTelegram } from "./values";

export const MAX_TELEGRAMS = 500;

class Live {
  api = new HttpApi();
  status = $state<Status | null>(null);
  values = $state<DeviceValues[]>([]);
  categories = $state<CategoryInfo[]>([]);
  telegrams = $state<TelegramInfo[]>([]);
  identity = $state<Identity | null>(null);
  stream = $state<StreamState>("connecting");
  error = $state<string | null>(null);
  /** Ticks every second, for ages. */
  now = $state(Date.now());

  private unsubscribe: (() => void) | null = null;
  private timer: ReturnType<typeof setInterval> | null = null;

  async load() {
    try {
      const [status, values, categories, telegrams, identity] = await Promise.all([
        this.api.health(),
        this.api.values(),
        this.api.categories(),
        this.api.telegrams(MAX_TELEGRAMS),
        this.api.me(),
      ]);
      this.status = status;
      this.categories = categories;
      this.values = values;
      this.telegrams = telegrams;
      this.identity = identity;
      this.error = null;
    } catch (err) {
      this.error = err instanceof Error ? err.message : String(err);
    }
  }

  start() {
    this.unsubscribe = this.api.subscribe({
      onEvent: (event) => {
        if (event.type === "telegram") {
          this.telegrams = appendBounded(this.telegrams, event, MAX_TELEGRAMS);
          this.values = applyTelegram(this.values, event);
          if (this.status) this.status = countTelegram(this.status, event);
        } else {
          this.status = event;
        }
      },
      onResync: () => void this.load(),
      onState: (state) => {
        // after a reconnect, catch up on what was missed
        if (state === "open" && this.stream !== "open") void this.load();
        this.stream = state;
      },
    });
    this.timer = setInterval(() => (this.now = Date.now()), 1000);
  }

  stop() {
    this.unsubscribe?.();
    if (this.timer) clearInterval(this.timer);
  }

  async refreshIdentity() {
    try {
      this.identity = await this.api.me();
    } catch {
      /* keep the old one */
    }
  }
}

export const live = new Live();
