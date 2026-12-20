import { test, expect } from "./fixtures";

test("the bus monitor shows the replayed telegrams as they arrive", async ({ page, open }) => {
  await open(page, "monitor");
  const rows = page.locator("tbody tr");

  // a telegram of the Wolf heat pump (address 08), then more of them: the WebSocket is live
  await expect(rows.filter({ hasText: "→ 08" }).first()).toBeVisible();
  const first = await rows.count();
  await expect.poll(() => rows.count()).toBeGreaterThan(first);

  // the filter and the buttons
  await page.getByLabel("Address").fill("08");
  await expect(rows.filter({ hasNotText: "→ 08" })).toHaveCount(0);
  // Clear empties the list; with a telegram every 200 ms new rows may come
  // before the check, so the count drops rather than reaching exactly 0
  await expect.poll(() => rows.count()).toBeGreaterThan(5);
  const before = await rows.count();
  await page.getByRole("button", { name: "Clear" }).click();
  await expect.poll(() => rows.count()).toBeLessThan(before);
  await expect(rows.first()).toBeVisible(); // new telegrams after the clear
});
