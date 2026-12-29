import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./e2e",
  outputDir: "./.tmp/playwright-results",
  timeout: 180_000,
  expect: { timeout: 15_000 },
  workers: 1,
  preserveOutput: "failures-only",
  forbidOnly: !!process.env.CI,
  reporter: [["list"], ["html", { open: "never", outputFolder: ".tmp/playwright-report" }]],
  use: {
    actionTimeout: 15_000,
  },
});
