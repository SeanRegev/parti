const { defineConfig } = require("@playwright/test");

const port = 4173;

module.exports = defineConfig({
  // One worker on CI: cold starts of the static server time out when several pages load at once.
  workers: process.env.CI ? 1 : undefined,
  retries: process.env.CI ? 1 : 0,
  testDir: "tests",
  reporter: [["list"]],
  use: {
    baseURL: `http://127.0.0.1:${port}`,
    locale: "he-IL",
  },
  projects: [{ name: "chromium", use: { browserName: "chromium" } }],
  webServer: {
    command: "node serve.js",
    url: `http://127.0.0.1:${port}`,
    env: { PORT: String(port) },
    reuseExistingServer: !process.env.CI,
  },
});
