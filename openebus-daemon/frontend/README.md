# openebus-daemon web UI

Svelte 5 + TypeScript + Vite. `npm run build` writes `dist/`, which the daemon
embeds into its binary (`cargo build` after the UI build).

```sh
npm ci
npm run dev      # http://localhost:5173, proxies /api to the daemon on 127.0.0.1:8090
npm run check    # svelte-check (types)
npm test         # vitest
npm run gen:api  # regenerate src/lib/api/generated.ts from the daemon's OpenAPI description
```

Views: Overview (latest values per device), Bus monitor (live telegrams with
filters), Send (needs a user with the `send` permission; the browser asks for
the login), System (adapter, counters, access).
