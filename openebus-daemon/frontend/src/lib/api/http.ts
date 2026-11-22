/** fetch + EventSource client of the daemon's API under `/api/v1`. */
import type { ApiEvent, CategoryInfo, DeviceValues, Identity, PluginInfo, SendRequest, SendResponse, Status, TelegramInfo } from "./types";

export class ApiError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

/** Text of an error body `{"error": "..."}`. */
export function errorMessage(body: unknown, fallback: string): string {
  const error = (body as { error?: unknown } | null)?.error;
  return typeof error === "string" ? error : fallback;
}

export type StreamState = "connecting" | "open" | "closed";

export interface Subscription {
  onEvent: (event: ApiEvent) => void;
  onResync: () => void;
  onState: (state: StreamState) => void;
}

export class HttpApi {
  constructor(private readonly base = "/api/v1") {}

  private async request<T>(method: string, path: string, body?: unknown): Promise<T> {
    let response: Response;
    try {
      response = await fetch(this.base + path, {
        method,
        headers: body === undefined ? undefined : { "Content-Type": "application/json" },
        body: body === undefined ? undefined : JSON.stringify(body),
        // send the credentials the browser has for this site (Basic auth)
        credentials: "same-origin",
      });
    } catch (err) {
      throw new ApiError(0, err instanceof Error ? err.message : "network error");
    }
    if (!response.ok) {
      let parsed: unknown = null;
      try {
        parsed = await response.json();
      } catch {
        /* not JSON */
      }
      throw new ApiError(response.status, errorMessage(parsed, response.statusText || `HTTP ${response.status}`));
    }
    return (await response.json()) as T;
  }

  health = () => this.request<Status>("GET", "/health");
  values = () => this.request<DeviceValues[]>("GET", "/values");
  plugins = () => this.request<PluginInfo[]>("GET", "/plugins");
  categories = () => this.request<CategoryInfo[]>("GET", "/categories");
  telegrams = (limit = 500) => this.request<TelegramInfo[]>("GET", `/telegrams?limit=${limit}`);
  me = () => this.request<Identity>("GET", "/me");
  /** Sends a telegram; without credentials the browser asks for them. */
  send = (request: SendRequest) => this.request<SendResponse>("POST", "/send", request);

  /** Opens the event stream; EventSource reconnects by itself. */
  subscribe({ onEvent, onResync, onState }: Subscription): () => void {
    const source = new EventSource(this.base + "/events");
    onState("connecting");
    source.onopen = () => onState("open");
    source.onerror = () => onState(source.readyState === EventSource.CLOSED ? "closed" : "connecting");
    for (const type of ["telegram", "status"] as const) {
      source.addEventListener(type, (e) => {
        try {
          onEvent(JSON.parse((e as MessageEvent<string>).data) as ApiEvent);
        } catch (err) {
          console.error(`bad ${type} event`, err);
        }
      });
    }
    source.addEventListener("resync", () => onResync());
    return () => {
      source.close();
      onState("closed");
    };
  }
}
