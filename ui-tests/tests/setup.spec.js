// The setup cards and the projects list against a fake Tauri.
const { test, expect } = require("@playwright/test");

const STUB = () => {
  window.__calls = [];
  window.__script = { step: "ready", projects: [], cards: [] };
  window.__TAURI__ = {
    core: {
      invoke: (command, args) => {
        window.__calls.push({ command, args });
        const s = window.__script;
        if (command === "setup_state") return Promise.resolve(s.step);
        if (command === "list_projects") return Promise.resolve(s.projects);
        if (command === "mac_permission_cards") return Promise.resolve(s.cards);
        if (command === "install_claude" && s.installError) return Promise.reject(s.installError);
        if (command === "install_claude" || command === "sign_in") {
          s.step = s.after || "ready";
          return Promise.resolve();
        }
        if (command === "add_project") {
          s.projects = [...s.projects, { name: "בית כהן", folder: args.folder, session_id: "id-1", started: false }];
          return Promise.resolve(s.projects[0]);
        }
        if (command === "remove_project") {
          s.projects = [];
          return Promise.resolve();
        }
        return Promise.resolve();
      },
    },
    event: { listen: () => Promise.resolve(() => {}) },
  };
};

async function open(page, script) {
  await page.addInitScript(STUB);
  await page.addInitScript((s) => Object.assign(window.__script, s), script || {});
  await page.goto("/");
}

const called = (page, name) => page.evaluate((n) => window.__calls.filter((c) => c.command === n), name);

test("ready_hides_the_setup", async ({ page }) => {
  await open(page, { step: "ready" });
  await expect(page.locator("#setup")).toBeHidden();
});

test("install_step_shows_a_button_and_moves_on", async ({ page }) => {
  await open(page, { step: "install_claude", after: "sign_in" });
  await expect(page.locator("#setup")).toContainText("להתקין את Claude");
  await page.getByRole("button", { name: "התקנה" }).click();
  await expect(page.locator("#setup")).toContainText("התחברות");
  expect((await called(page, "install_claude")).length).toBe(1);
});

test("install_failure_shows_one_plain_line", async ({ page }) => {
  await open(page, { step: "install_claude", installError: "ההתקנה לא הצליחה. נסו שוב." });
  await page.getByRole("button", { name: "התקנה" }).click();
  await expect(page.locator("#setup [role=alert]")).toHaveText("ההתקנה לא הצליחה. נסו שוב.");
  await expect(page.getByRole("button", { name: "התקנה" })).toBeEnabled();
});

test("setup_uses_no_programmer_words", async ({ page }) => {
  await open(page, { step: "install_claude" });
  const text = await page.locator("#setup").innerText();
  for (const word of ["CLI", "terminal", "API", "token", "טרמינל"]) expect(text).not.toContain(word);
});

test("mac_step_has_a_card_per_permission_and_opens_the_setting", async ({ page }) => {
  const cards = [
    { id: "automation-photoshop", title: "שליטה ב-Photoshop", why: "x", picture: "placeholder:automation" },
    { id: "screen-recording", title: "צילום מסך", why: "y", picture: "placeholder:screen-recording" },
  ];
  await open(page, { step: "mac_permissions", cards });
  await expect(page.locator(".perm-card")).toHaveCount(2);
  await page.locator(".perm-card").nth(1).getByRole("button", { name: "פתיחת ההגדרה" }).click();
  const calls = await called(page, "open_setting");
  expect(calls[0].args).toEqual({ id: "screen-recording" });
  await page.getByRole("button", { name: "סיימתי" }).click();
  expect((await called(page, "confirm_mac_permissions")).length).toBe(1);
});

test("projects_add_list_and_remove", async ({ page }) => {
  await open(page);
  await page.locator("#project-folder").fill("C:\\בית כהן");
  await page.getByRole("button", { name: "הוספת פרויקט" }).click();
  await expect(page.locator(".project-name")).toHaveText("בית כהן");
  await page.getByRole("button", { name: "פתיחה" }).click();
  expect((await called(page, "open_project"))[0].args).toEqual({ sessionId: "id-1" });
  await page.getByRole("button", { name: "הסרה מהרשימה" }).click();
  await expect(page.locator(".project-name")).toHaveCount(0);
});
