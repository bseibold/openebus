import { defineConfig } from "vitest/config";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// The firmware embeds the build output (dist/), gzipped (see firmware/build.rs).
// `npm run dev` proxies the API to a running adapter: OPENEBUS_DEVICE=<ip>.
const device = `http://${process.env.OPENEBUS_DEVICE ?? "192.168.4.1"}`;

export default defineConfig({
  plugins: [svelte()],
  build: { outDir: "dist", emptyOutDir: true, sourcemap: false, assetsInlineLimit: 0 },
  server: {
    proxy: {
      "/api": device,
      "/update": device,
      "/status": device,
      "/ws": { target: device.replace("http", "ws"), ws: true },
    },
  },
  test: { environment: "node", include: ["src/**/*.test.ts"] },
});
