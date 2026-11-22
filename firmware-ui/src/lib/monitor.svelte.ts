/** Live bus traffic over the WebSocket API, while the monitor page is open. */
import { appendBounded, entryOf, type Entry } from "./monitor";

const MAX = 300;
const RETRY_MS = 3000;

export type MonitorState = "connecting" | "open" | "closed";

class Monitor {
  entries = $state<Entry[]>([]);
  state = $state<MonitorState>("connecting");
  private socket: WebSocket | null = null;
  private retry: ReturnType<typeof setTimeout> | null = null;
  private wanted = false;

  start() {
    this.wanted = true;
    this.connect();
  }

  /** Closes the connection: it occupies one of the adapter's few connection slots. */
  stop() {
    this.wanted = false;
    if (this.retry) clearTimeout(this.retry);
    this.socket?.close();
    this.socket = null;
  }

  clear() {
    this.entries = [];
  }

  private connect() {
    this.state = "connecting";
    const url = `${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/ws`;
    const socket = new WebSocket(url);
    this.socket = socket;
    socket.onopen = () => (this.state = "open");
    socket.onmessage = (e) => {
      let message: unknown;
      try {
        message = JSON.parse(String(e.data));
      } catch {
        return;
      }
      const entry = entryOf(message, Date.now());
      if (entry) this.entries = appendBounded(this.entries, entry, MAX);
    };
    socket.onclose = () => {
      if (this.socket !== socket) return;
      this.state = "closed";
      if (this.wanted) this.retry = setTimeout(() => this.connect(), RETRY_MS);
    };
  }
}

export const monitor = new Monitor();
