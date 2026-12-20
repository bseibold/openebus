import { test, expect } from "./fixtures";

const PASSWORD = "correct horse battery";

test("a password protects the settings: set it, log in, log out, a wrong one is refused", async ({ page, open }) => {
  await open(page, "settings");
  await expect(page.getByText("No password is set")).toBeVisible();

  // set it in the UI
  await page.getByLabel("New password").fill(PASSWORD);
  await page.getByLabel("Repeat").fill(PASSWORD);
  await page.getByRole("button", { name: "Set password" }).click();
  // the settings are locked at once: the page asks for the password it has just set
  await expect(page.getByText("Changes need the adapter's password.")).toBeVisible();
  await expect(page.getByLabel("Retries after lost arbitration")).toHaveCount(0);

  // a wrong password
  await page.getByLabel("Password", { exact: true }).fill("not the password");
  await page.getByRole("button", { name: "Log in", exact: true }).click();
  await expect(page.getByRole("alert").filter({ hasText: "Wrong password." })).toBeVisible();
  await expect(page.getByLabel("Retries after lost arbitration")).toHaveCount(0);

  // the right one
  await page.getByLabel("Password", { exact: true }).fill(PASSWORD);
  await page.getByRole("button", { name: "Log in", exact: true }).click();
  await expect(page.getByLabel("Retries after lost arbitration")).toBeVisible();
  await expect(page.getByText("logged in", { exact: true })).toBeVisible();

  // logged in survives a reload (the session is a cookie), logging out ends it
  await page.reload();
  await expect(page.getByLabel("Retries after lost arbitration")).toBeVisible();
  await page.getByRole("button", { name: "Log out" }).click();
  await expect(page.getByText("Changes need the adapter's password.")).toBeVisible();
  await expect(page.getByText("logged in", { exact: true })).toHaveCount(0);
});
