import { test, expect } from "./fixtures";

test("the status page shows the simulated board, its version and the bus signal", async ({ page, sim, open }) => {
  await open(page, "");
  const status = await sim.api("/api/status");
  const value = (label: string) => page.locator("dt", { hasText: new RegExp(`^${label}$`) }).locator("+ dd");

  await expect(value("Board")).toHaveText("sim");
  await expect(value("Version")).toHaveText(status.firmware.version);
  await expect(value("Channel")).toHaveText("dev");
  // the replay is a bus with a signal
  await expect(page.getByText("eBUS signal", { exact: true })).toBeVisible();
  await expect(page.getByText("no eBUS signal")).toHaveCount(0);
});

test("no page logs an error to the console", async ({ page, open }) => {
  const problems: string[] = [];
  page.on("console", (m) => m.type() === "error" && problems.push(`console: ${m.text()}`));
  page.on("pageerror", (e) => problems.push(`exception: ${e.message}`));
  page.on("requestfailed", (r) => problems.push(`request failed: ${r.url()}`));

  await open(page, "");
  for (const name of ["Values", "Bus monitor", "Settings", "Update", "Status"]) {
    await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name }).click();
    await expect(page.getByRole("link", { name, exact: true, includeHidden: false })).toHaveAttribute(
      "aria-current",
      "page",
    );
    await page.waitForTimeout(500); // the page's own requests and the WebSocket of the monitor
  }
  expect(problems).toEqual([]);
});
