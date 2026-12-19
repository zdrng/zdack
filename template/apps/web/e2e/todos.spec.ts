import { type Page, expect, test } from "@playwright/test";

/**
 * The web shell end to end: the built page, the bridge as WebAssembly, the server shell and
 * both cores. The server keeps its state for the whole run, so each test uses its own titles.
 * Every test fails on a script error, a console error or a CSP violation.
 */
test.beforeEach(async ({ page }) => {
  const problems: string[] = [];
  page.on("pageerror", (e) => problems.push(`page error: ${e.message}`));
  page.on("console", (m) => {
    if (m.type() === "error") problems.push(`console: ${m.text()}`);
  });
  await page.addInitScript(() => {
    document.addEventListener("securitypolicyviolation", (e) => {
      console.error(`CSP violation: ${e.violatedDirective} ${e.blockedURI}`);
    });
  });
  problemsOf.set(page, problems);
});

test.afterEach(({ page }) => {
  expect(problemsOf.get(page), "no script errors, console errors or CSP violations").toEqual([]);
});

const problemsOf = new WeakMap<Page, string[]>();

async function open(page: Page): Promise<void> {
  await page.goto("/");
  await expect(page.getByRole("status")).toBeHidden(); // the list has loaded
}

test("a todo is added, trimmed by the core, and the draft is cleared", async ({ page }) => {
  await open(page);
  const input = page.getByRole("textbox", { name: "New todo" });
  await input.fill("  Buy milk  ");
  await page.getByRole("button", { name: "Add" }).click();
  await expect(page.getByRole("checkbox", { name: "Buy milk", exact: true })).toBeVisible();
  await expect(input).toHaveValue("");
});

test("the add button is enabled exactly when the core says the draft is a title", async ({ page }) => {
  await open(page);
  const add = page.getByRole("button", { name: "Add" });
  await expect(add).toBeDisabled();
  await page.getByRole("textbox", { name: "New todo" }).fill("   ");
  await expect(add).toBeDisabled();
  await page.getByRole("textbox", { name: "New todo" }).fill("x".repeat(201));
  await expect(add).toBeDisabled();
  await page.getByRole("textbox", { name: "New todo" }).fill("Call mom");
  await expect(add).toBeEnabled();
});

test("a completion and a reopen reach the server", async ({ page }) => {
  await open(page);
  await page.getByRole("textbox", { name: "New todo" }).fill("Water plants");
  await page.getByRole("button", { name: "Add" }).click();
  const box = page.getByRole("checkbox", { name: "Water plants", exact: true });
  // Not `check()`: the box shows what the core says, and it says "done" once the server has
  // confirmed, not on the click.
  await box.click();
  await expect(box).toBeChecked();
  await expect(box).toBeEnabled(); // the completion is no longer in flight

  await open(page); // a new page, a new core: the state comes from the server
  await expect(box).toBeChecked();
  await box.click();
  await expect(box).not.toBeChecked();
  await expect(box).toBeEnabled();
  await open(page);
  await expect(box).not.toBeChecked();
});

test("the page cannot turn a string into markup (Trusted Types)", async ({ page }) => {
  await open(page);
  const sink = await page.evaluate(() => {
    try {
      // eslint-disable-next-line no-restricted-syntax -- the point: the policy must block this sink
      document.body.insertAdjacentHTML("beforeend", "<b>injected</b>");
      return "allowed";
    } catch {
      return "blocked";
    }
  });
  expect(sink).toBe("blocked");
  // The blocked sink is reported (a violation and a console error); here it is the point.
  const blocked = (p: string): boolean => p.includes("require-trusted-types-for") || p.includes("TrustedHTML");
  problemsOf.set(page, (problemsOf.get(page) ?? []).filter((p) => !blocked(p)));
});
