import { test as base, expect, type Page } from "@playwright/test";
import { spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import type { AddressInfo } from "node:net";
import { BIN_DIR, DIST, UPDATE_KEY_PUB, UPDATE_SERVER_DIR } from "./paths";

/** A running simulator: its URL and a small client of its HTTP API (what a script or another tab would do). */
export interface Sim {
  url: string;
  /** GET (no body) or POST (JSON body) to the API; the JSON of the answer, or null. */
  api(path: string, body?: unknown): Promise<any>;
  /** What the simulator wrote to stderr so far. */
  log(): string;
  /** Restarts the adapter and waits until the new boot serves (its `boot_id` is another one). */
  reboot(): Promise<void>;
}

interface Options {
  /** The simulator checks the update server of the worker and trusts its signing key. */
  updates: boolean;
}

interface Fixtures extends Options {
  sim: Sim;
  /** `#/settings` etc. loaded, with the adapter's data in. */
  open: (page: Page, route: string) => Promise<void>;
}

interface WorkerFixtures {
  /** URL of a static server of the signed update (firmware-ui/e2e/.work/server). */
  updateServer: string;
}

const CONTENT_TYPES: Record<string, string> = { ".json": "application/json", ".bin": "application/octet-stream" };

function startSimulator(extra: string[]): Promise<{ proc: ChildProcess; url: string; log: () => string }> {
  return new Promise((resolve, reject) => {
    const proc = spawn(
      path.join(BIN_DIR, "openebus-sim"),
      ["--listen", "127.0.0.1:0", "--ui", DIST, "--replay-ms", "200", ...extra],
      { stdio: ["ignore", "ignore", "pipe"] },
    );
    let text = "";
    const timer = setTimeout(() => {
      proc.kill();
      reject(new Error(`the simulator did not start:\n${text}`));
    }, 10_000);
    proc.stderr!.on("data", (chunk: Buffer) => {
      text += chunk.toString();
      const m = /simulated adapter on (http:\/\/\S+)/.exec(text);
      if (m) {
        clearTimeout(timer);
        resolve({ proc, url: m[1]!, log: () => text });
      }
    });
    proc.on("error", reject);
    proc.on("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`the simulator exited with ${code}:\n${text}`));
    });
  });
}

export const test = base.extend<Fixtures, WorkerFixtures>({
  updates: [false, { option: true }],

  updateServer: [
    // eslint-disable-next-line no-empty-pattern
    async ({}, use) => {
      const server = http.createServer((req, res) => {
        const file = path.join(UPDATE_SERVER_DIR, decodeURIComponent(new URL(req.url ?? "/", "http://x").pathname));
        if (!file.startsWith(UPDATE_SERVER_DIR + path.sep) || !fs.existsSync(file) || !fs.statSync(file).isFile()) {
          res.writeHead(404).end();
          return;
        }
        // the adapter does not read chunked answers: a length, as every file server sends
        res.writeHead(200, {
          "Content-Type": CONTENT_TYPES[path.extname(file)] ?? "application/octet-stream",
          "Content-Length": fs.statSync(file).size,
        });
        fs.createReadStream(file).pipe(res);
      });
      await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
      await use(`http://127.0.0.1:${(server.address() as AddressInfo).port}`);
      server.close();
    },
    { scope: "worker" },
  ],

  // a simulator per test: its state (settings, password, definitions) starts empty
  sim: async ({ updates, updateServer }, use) => {
    const extra = updates ? ["--update-server", updateServer, "--firmware-key", UPDATE_KEY_PUB] : [];
    const { proc, url, log } = await startSimulator(extra);
    const api = async (route: string, body?: unknown) => {
      const r = await fetch(url + route, {
        method: body === undefined ? "GET" : "POST",
        headers: { "Content-Type": "application/json" },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      return r.json().catch(() => null);
    };
    const sim: Sim = {
      url,
      api,
      log,
      async reboot() {
        const before = (await api("/api/status")).boot_id;
        await api("/api/reboot", {});
        await expect
          .poll(async () => (await api("/api/status").catch(() => null))?.boot_id ?? before, { timeout: 15_000 })
          .not.toBe(before);
      },
    };
    await use(sim);
    proc.kill();
  },

  baseURL: async ({ sim }, use) => use(sim.url),

  open: async ({ baseURL }, use) => {
    await use(async (page, route) => {
      await page.goto(`${baseURL}/#/${route}`);
      // the status poll has answered: the badge of the bus signal is there
      await page.getByText(/eBUS signal/).waitFor();
    });
  },
});

export { expect };
