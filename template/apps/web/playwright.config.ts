import { defineConfig, devices } from "@playwright/test";

/**
 * The browser tests run the built page (`vite preview`, with its Content Security Policy)
 * against the real server shell and the real core: nothing is mocked. Both start fresh for
 * every run. Browsers come from the zdack dev shell (PLAYWRIGHT_BROWSERS_PATH), so
 * @playwright/test must be the version the shell's browsers were built for.
 */
export default defineConfig({
  testDir: "e2e",
  forbidOnly: true,
  retries: 0,
  workers: 1,
  reporter: "list",
  use: { baseURL: "http://127.0.0.1:4173", trace: "off" },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
  webServer: [
    {
      command: "cargo run --quiet --release -p server-shell",
      cwd: "../..",
      url: "http://127.0.0.1:3000/todos", // 401 without a token: up
      reuseExistingServer: false,
      timeout: 300_000,
      stdout: "ignore",
    },
    {
      command: "pnpm exec vite preview",
      url: "http://127.0.0.1:4173",
      reuseExistingServer: false,
    },
  ],
});
