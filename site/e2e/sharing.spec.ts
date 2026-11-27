import { expect, test } from "@playwright/test";

test("the entry turns shared on the third company", async ({ page }) => {
  await page.goto("/#sharing");
  await expect(page.locator("#sharing")).toHaveAttribute("data-ready", "true", { timeout: 20_000 });
  const entry = page.locator("#sh-entry");
  await page.getByRole("button", { name: "Company A asks" }).click();
  await page.getByRole("button", { name: "Company A asks" }).click();
  await expect(entry).toHaveAttribute("data-visibility", "private");
  await page.getByRole("button", { name: "Company B asks" }).click();
  await expect(entry).toHaveAttribute("data-visibility", "private");
  await page.getByRole("button", { name: "Company C asks" }).click();
  await expect(entry).toHaveAttribute("data-visibility", "shared");
  await page.locator("#sh-input").fill("Email jane@example.org the refund policy");
  await page.locator("#sh-input").dispatchEvent("change");
  for (const c of ["A", "B", "C"]) await page.getByRole("button", { name: `Company ${c} asks` }).click();
  await expect(entry).toHaveAttribute("data-visibility", "private");
});
