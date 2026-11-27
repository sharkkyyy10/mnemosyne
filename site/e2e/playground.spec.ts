import { expect, test } from "@playwright/test";

test("playground tells France from Spain", async ({ page }) => {
  await page.goto("/");
  await expect(page.locator("#pg")).toHaveAttribute("data-ready", "true", { timeout: 20_000 });
  const input = page.locator("#pg-input");
  await input.fill("What is the refund policy for France?");
  await expect(page.getByTestId("decision")).toHaveText("HIT");
  await input.fill("What is the refund policy for Spain?");
  await expect(page.getByTestId("decision")).toHaveText("MISS");
  await expect(page.getByTestId("reason")).toContainText("COUNTRY differs");
});

test("hot temperature bypasses and numbers come from bench.json", async ({ page }) => {
  await page.goto("/");
  await expect(page.locator("#pg")).toHaveAttribute("data-ready", "true", { timeout: 20_000 });
  await page.locator("#pg-temp").selectOption("1");
  await expect(page.getByTestId("decision")).toHaveText("BYPASS");
  await expect(page.locator('[data-bench="hit"]').first()).toHaveText(/%$/);
  await expect(page.locator("#chart svg")).toBeVisible();
});

test("responsive down to 360 px", async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 800 });
  await page.goto("/");
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  expect(overflow).toBeLessThanOrEqual(0);
});
