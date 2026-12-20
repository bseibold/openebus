import { defineConfig } from "@playwright/test";

// Browser tests of the web interface against the host simulator (openebus-sim). Every test starts a simulator of
// its own on a free port (e2e/fixtures.ts), so none sees the state of another. Nothing is built here, first:
//   npm run build                                            (this directory: dist/)
//   cargo build -p openebus-sim -p openebus-cli              (the workspace: target/debug/)
// PLAYWRIGHT_CHROMIUM_EXECUTABLE runs another Chromium than the one `npx playwright install chromium` fetches.
// OPENEBUS_BIN_DIR is where the openebus and simulator binaries are (default: ../target/debug).
const executablePath = process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE || undefined;

export default defineConfig({
  testDir: "e2e",
  globalSetup: "./e2e/global-setup.ts",
  outputDir: "test-results",
  fullyParallel: true,
  workers: process.env.CI ? 2 : 4,
  forbidOnly: !!process.env.CI,
  retries: 0,
  timeout: 60_000,
  expect: { timeout: 10_000 },
  reporter: process.env.CI ? [["list"], ["html", { open: "never" }]] : [["list"]],
  use: {
    // the texts the tests look for are the English ones
    locale: "en-US",
    trace: "retain-on-failure",
    launchOptions: { executablePath },
  },
  projects: [{ name: "chromium", use: { browserName: "chromium" } }],
});
