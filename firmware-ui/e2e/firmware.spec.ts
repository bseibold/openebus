// A new firmware brings its own web interface: a page that is open reloads itself when the adapter runs a new
// build, unless a form has unsaved changes; then it shows a banner. The new build comes from a real update: the
// simulator checks the update server (a static server of the test, with an image signed by a key it trusts)
// and installs it, as the adapter does.
import type { Page } from "@playwright/test";
import { test, expect } from "./fixtures";

test.use({ updates: true });

test("a new firmware reloads a clean page and warns an edited one", async ({ browser, baseURL, sim }) => {
  const retries = (p: Page) => p.getByLabel("Retries after lost arbitration");
  const banner = (p: Page) => p.getByText("The adapter runs a new firmware");

  // two tabs of the settings, the old interface; the second has an unsaved edit
  const context = await browser.newContext({ baseURL });
  const clean = await context.newPage();
  const edited = await context.newPage();
  for (const p of [clean, edited]) {
    await p.goto("/#/settings");
    await expect(retries(p)).toHaveValue("3");
    await p.evaluate(() => ((window as unknown as { __old: boolean }).__old = true));
  }
  await retries(edited).fill("9");
  const old = (p: Page) => p.evaluate(() => (window as unknown as { __old?: boolean }).__old === true);

  const before = (await sim.api("/api/status")).firmware;
  await sim.api("/api/updates/check", {});
  await expect.poll(async () => (await sim.api("/api/status")).updates.available?.version).toBe("2.0.0");
  await sim.api("/api/updates/install", {});
  await expect
    .poll(async () => (await sim.api("/api/status").catch(() => null))?.firmware.version, { timeout: 15_000 })
    .toBe("2.0.0");
  const after = (await sim.api("/api/status")).firmware;
  expect(after.build).not.toBe(before.build);

  // the tab without changes loads the new interface by itself ...
  await expect.poll(() => old(clean), { timeout: 20_000 }).toBe(false);
  await expect(retries(clean)).toHaveValue("3");
  // ... the other one says so, and keeps what was typed
  await expect(banner(edited)).toBeVisible({ timeout: 20_000 });
  expect(await old(edited)).toBe(true);
  await expect(retries(edited)).toHaveValue("9");
  await expect(banner(clean)).toHaveCount(0);

  // the banner's button loads it
  await edited.getByRole("button", { name: "Reload" }).click();
  await expect.poll(() => old(edited)).toBe(false);
  await expect(banner(edited)).toHaveCount(0);
  await context.close();
});
