import { test, expect } from "./fixtures";

test("a changed setting is saved and still there after a reload", async ({ page, open }) => {
  await open(page, "settings");
  const retries = page.getByLabel("Retries after lost arbitration");
  await expect(retries).toHaveValue("3");

  await retries.fill("7");
  await page.locator("form").filter({ has: retries }).getByRole("button", { name: "Save" }).click();
  await expect(page.getByRole("status").filter({ hasText: "Saved." })).toBeVisible();

  await page.reload();
  await expect(retries).toHaveValue("7");
});
