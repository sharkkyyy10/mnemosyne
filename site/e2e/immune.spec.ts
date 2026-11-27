import { expect, test } from "@playwright/test";

test.use({ reducedMotion: "reduce" });

test("a false hit forms an antibody and the next attack is blocked", async ({ page }) => {
  await page.goto("/#immune");
  await expect(page.locator("#immune")).toHaveAttribute("data-ready", "true", { timeout: 20_000 });
  await page.getByRole("button", { name: "Run the immune response" }).click();
  await expect(page.locator("#im-steps li")).toHaveCount(4);
  await expect(page.locator("#im-steps .im-bad")).toContainText("false hit");
  await expect(page.getByTestId("im-reason")).toContainText("LEARNED_");
});
