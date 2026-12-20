import { test, expect } from "./fixtures";
import { OEDF } from "./paths";

test("a definition is uploaded, bound to an address, decodes the replayed values and is removed again", async ({
  page,
  open,
}) => {
  page.on("dialog", (dialog) => void dialog.accept());

  // upload (the card of the definitions on the Update page)
  await open(page, "update");
  await expect(page.getByText("No definitions installed.")).toBeVisible();
  const file = page.getByLabel("Definition file");
  await file.setInputFiles(OEDF);
  await page.locator("form").filter({ has: file }).getByRole("button", { name: "Upload and install" }).click();
  await expect(page.getByRole("status").filter({ hasText: "wolf/cha installed" })).toBeVisible();
  await expect(page.getByRole("row", { name: /wolf\/cha/ })).toBeVisible();

  // bind address 08 to it
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Values" }).click();
  await page.getByRole("button", { name: "Add device" }).click();
  const row = page.getByRole("row").filter({ has: page.getByLabel("Address") });
  await row.getByLabel("Address").fill("08");
  await row.getByLabel("Name").fill("heatpump");
  await row.getByLabel("Type").selectOption("wolf/cha");
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByText("Saved; the values start anew.")).toBeVisible();

  // the replay's telegrams of address 08 decode: the outside temperature, e.g. 8.3 °C
  const outside = page.getByRole("row", { name: /^Outside temperature/ });
  // the Values page reloads every 10 s (REFRESH_MS): wait longer than that
  await expect(outside).toBeVisible({ timeout: 25_000 });
  await expect(outside).toContainText(/-?\d+([.,]\d)?\s*°C/);

  // remove it again
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Update" }).click();
  await page
    .getByRole("row", { name: /wolf\/cha/ })
    .getByRole("button", { name: "Remove" })
    .click();
  await expect(page.getByRole("status").filter({ hasText: "wolf/cha removed" })).toBeVisible();
  await expect(page.getByText("No definitions installed.")).toBeVisible();
});
