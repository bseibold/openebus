import { defineConfig } from "vitest/config";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// The daemon embeds the build output (dist/) into its binary.
export default defineConfig({
  plugins: [svelte()],
  build: { outDir: "dist", emptyOutDir: true, sourcemap: false },
  server: {
    proxy: { "/api": "http://127.0.0.1:8090" },
  },
  test: { environment: "node", include: ["src/**/*.test.ts"] },
});
