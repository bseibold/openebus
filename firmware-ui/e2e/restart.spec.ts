// The web interface follows restarts of the adapter (docs: restart.ts, device.svelte.ts): a form with no changes
// shows what the adapter has after it, an edited one keeps its edit and says that its settings may be out of date.
import { test, expect } from "./fixtures";

const STATUS_POLL_MS = 5_000;
// a restart is seen at the next status poll
const SEEN = { timeout: 3 * STATUS_POLL_MS };

test.describe("an adapter restart", () => {
  test("refills a form without changes", async ({ page, sim, open }) => {
    await open(page, "settings");
    const retries = page.getByLabel("Retries after lost arbitration");
    await expect(retries).toHaveValue("3");

    await sim.api("/api/config", { retries: 5 });
    await sim.reboot();

    await expect(retries).toHaveValue("5", SEEN);
    await expect(page.getByText("The adapter restarted and this form has unsaved changes")).toHaveCount(0);
  });

  test("keeps an edited form and says that it may be out of date", async ({ page, sim, open }) => {
    await open(page, "settings");
    const retries = page.getByLabel("Retries after lost arbitration");
    await expect(retries).toHaveValue("3");

    await retries.fill("9");
    await sim.api("/api/config", { retries: 4 });
    await sim.reboot();

    await expect(page.getByText("The adapter restarted and this form has unsaved changes")).toBeVisible(SEEN);
    await expect(retries).toHaveValue("9");
  });

  test("is noticed every time, also soon after the previous boot", async ({ page, sim, open }) => {
    // the page opens right after the first boot: both restarts follow within the 15 s in which the boot time
    // alone cannot tell a restart from a slow answer, only the boot id can
    await open(page, "settings");
    const retries = page.getByLabel("Retries after lost arbitration");
    await expect(retries).toHaveValue("3");

    await sim.api("/api/config", { retries: 5 });
    await sim.reboot();
    await expect(retries).toHaveValue("5", SEEN);

    await sim.api("/api/config", { retries: 6 });
    await sim.reboot();
    await expect(retries).toHaveValue("6", SEEN);
  });
});
