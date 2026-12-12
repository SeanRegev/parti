// The setup cards and the chats list (free chat + projects) against a fake Tauri.
const { test, expect } = require("@playwright/test");

const FREE = { name: "שיחה חופשית", folder: "/Users/dana/Documents/Parti", session_id: "free", started: true, free: true };

const STUB = () => {
  window.__calls = [];
  window.__listeners = {};
  window.__script = { step: "ready", projects: null, current: "free", pick: undefined };
  window.__TAURI__ = {
    core: {
      invoke: (command, args) => {
        window.__calls.push({ command, args });
        const s = window.__script;
        if (command === "setup_state") return Promise.resolve(s.step);
        if (command === "list_projects") return Promise.resolve(s.projects);
        if (command === "current_chat") return Promise.resolve(s.current);
        if (command === "install_claude" && s.installError) return Promise.reject(s.installError);
        if (command === "install_claude" || command === "sign_in") {
          s.step = s.after || "ready";
          return Promise.resolve();
        }
        if (command === "plugin:dialog|open") {
          if (s.pickError) return Promise.reject(s.pickError);
          return Promise.resolve(s.pick);
        }
        if (command === "add_project") {
          if (s.addError) return Promise.reject(s.addError);
          const name = args.folder.split(/[\\/]/).filter(Boolean).pop();
          const project = { name, folder: args.folder, session_id: "id-1", started: false, free: false };
          s.projects = [...s.projects, project];
          s.current = project.session_id;
          return Promise.resolve(project);
        }
        if (command === "open_project") {
          s.current = args.sessionId;
          return Promise.resolve();
        }
        if (command === "remove_project") {
          s.projects = s.projects.filter((p) => p.free || p.session_id !== args.sessionId);
          if (s.current === args.sessionId) s.current = "free";
          return Promise.resolve();
        }
        return Promise.resolve();
      },
    },
    event: {
      listen: (name, handler) => {
        (window.__listeners[name] = window.__listeners[name] || []).push(handler);
        return Promise.resolve(() => {});
      },
    },
  };
  window.__feed = (name, payload) => {
    for (const handler of window.__listeners[name] || []) handler({ payload });
  };
};

async function open(page, script) {
  await page.addInitScript(STUB);
  await page.addInitScript(
    ([s, free]) => {
      Object.assign(window.__script, s);
      if (!window.__script.projects) window.__script.projects = [free];
    },
    [script || {}, FREE]
  );
  await page.goto("/");
}

const called = (page, name) => page.evaluate((n) => window.__calls.filter((c) => c.command === n), name);
const feed = (page, name, payload) => page.evaluate(([n, p]) => window.__feed(n, p), [name, payload]);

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

test("signed_in_goes_straight_to_the_chat", async ({ page }) => {
  // Setup is install, sign in, done: after the sign-in the chat is there, no other step.
  await open(page, { step: "sign_in", after: "ready" });
  await page.getByRole("button", { name: "התחברות" }).click();
  await expect(page.locator("#setup")).toBeHidden();
  await expect(page.locator("#input")).toBeEditable();
  await expect(page.locator("#project-title")).toHaveText("שיחה חופשית");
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

test("mac_permissions_are_never_a_setup_step", async ({ page }) => {
  // An old answer naming the Mac step does not block anything.
  await open(page, { step: "mac_permissions" });
  await expect(page.locator("#setup")).toBeHidden();
  await expect(page.getByRole("button", { name: "סיימתי" })).toHaveCount(0);
  expect((await called(page, "mac_permission_cards")).length).toBe(0);
});

test("setup_check_from_the_app_shows_the_sign_in_again", async ({ page }) => {
  await open(page, { step: "ready" });
  await page.evaluate(() => (window.__script.step = "sign_in"));
  await feed(page, "setup:check", null);
  await expect(page.locator("#setup")).toContainText("התחברות");
});

test("other_chat_lines_do_not_check_the_setup", async ({ page }) => {
  await open(page, { step: "ready" });
  await expect(page.locator("#setup")).toBeHidden();
  const before = (await called(page, "setup_state")).length;
  await feed(page, "chat:notice", "Claude עדיין לא ענה. אפשר לחכות עוד, או לעצור ולשלוח שוב.");
  await page.waitForTimeout(200);
  expect((await called(page, "setup_state")).length).toBe(before);
});

test("free_chat_is_first_open_and_cannot_be_removed", async ({ page }) => {
  await open(page);
  const rows = page.locator("#project-list li");
  await expect(rows).toHaveCount(1);
  await expect(rows.first()).toContainText("שיחה חופשית");
  await expect(rows.first()).toHaveAttribute("aria-current", "true");
  await expect(rows.first().getByRole("button", { name: "הסרה מהרשימה" })).toHaveCount(0);
  await expect(page.locator("#crumb-project")).toHaveText("שיחה חופשית");
});

test("projects_add_switch_back_and_remove", async ({ page }) => {
  await open(page);
  await page.locator("#project-folder").fill("C:\\בית כהן");
  await page.getByRole("button", { name: "הוספת פרויקט" }).click();
  await expect(page.locator(".project-name")).toHaveText(["שיחה חופשית", "בית כהן"]);
  // Adding switched the chat to the project.
  await expect(page.locator("#project-title")).toHaveText("בית כהן");
  await expect(page.locator("#project-list li").nth(1)).toHaveAttribute("aria-current", "true");
  // Back to the free chat.
  await page.locator("#project-list li").first().getByRole("button", { name: "פתיחה" }).click();
  expect((await called(page, "open_project")).at(-1).args).toEqual({ sessionId: "free" });
  await expect(page.locator("#project-title")).toHaveText("שיחה חופשית");
  // To the project again, then remove it: the free chat comes back.
  await page.locator("#project-list li").nth(1).getByRole("button", { name: "פתיחה" }).click();
  await expect(page.locator("#project-title")).toHaveText("בית כהן");
  await page.getByRole("button", { name: "הסרה מהרשימה" }).click();
  await expect(page.locator(".project-name")).toHaveText(["שיחה חופשית"]);
  await expect(page.locator("#project-title")).toHaveText("שיחה חופשית");
});

test("switching_chats_clears_the_log", async ({ page }) => {
  await open(page);
  await feed(page, "chat:event", { kind: "text", text: "תשובה בשיחה החופשית" });
  await expect(page.locator("#log")).toContainText("תשובה בשיחה החופשית");
  await page.locator("#project-folder").fill("/Users/dana/בית");
  await page.getByRole("button", { name: "הוספת פרויקט" }).click();
  await expect(page.locator("#project-title")).toHaveText("בית");
  await expect(page.locator("#log")).not.toContainText("תשובה בשיחה החופשית");
});

// The path that did nothing on the Mac: the picker's answer must add the project and open it,
// even when the dialog's own script is not on the page (the command is called directly).
test("folder_pick_without_dialog_script_adds_and_opens_the_project", async ({ page }) => {
  await open(page, { pick: "/Users/dana/Documents/בית לוי" });
  expect(await page.evaluate(() => Boolean(window.__TAURI__.dialog))).toBe(false);
  await expect(page.getByRole("button", { name: "פתיחת פרויקט…" })).toBeVisible();
  await page.getByRole("button", { name: "פתיחת פרויקט…" }).click();
  const picked = await called(page, "plugin:dialog|open");
  expect(picked[0].args.options).toMatchObject({ directory: true, multiple: false });
  expect((await called(page, "add_project"))[0].args).toEqual({ folder: "/Users/dana/Documents/בית לוי" });
  await expect(page.locator("#project-title")).toHaveText("בית לוי");
  await expect(page.locator("#crumb-project")).toHaveText("בית לוי");
  await expect(page.getByRole("button", { name: "פתיחת פרויקט…" })).toBeEnabled();
});

test("folder_pick_cancel_does_nothing", async ({ page }) => {
  await open(page, { pick: null });
  await page.getByRole("button", { name: "פתיחת פרויקט…" }).click();
  await expect(page.getByRole("button", { name: "פתיחת פרויקט…" })).toBeEnabled();
  expect((await called(page, "add_project")).length).toBe(0);
  await expect(page.locator("#project-notice")).toBeHidden();
  await expect(page.locator("#project-title")).toHaveText("שיחה חופשית");
});

test("folder_pick_problems_are_one_plain_line", async ({ page }) => {
  await open(page, { pickError: "dialog failed" });
  await page.getByRole("button", { name: "פתיחת פרויקט…" }).click();
  await expect(page.locator("#project-notice")).toHaveText(/לא הצלחנו לפתוח את בחירת התיקייה/);
  await expect(page.locator("#project-notice")).not.toContainText("dialog");
  // A folder that is gone: the app's own plain line.
  await page.evaluate(() => {
    window.__script.pickError = null;
    window.__script.pick = "/gone";
    window.__script.addError = "התיקייה לא נמצאה";
  });
  await page.getByRole("button", { name: "פתיחת פרויקט…" }).click();
  await expect(page.locator("#project-notice")).toHaveText("התיקייה לא נמצאה");
});

// Nothing can be off-screen: in the smallest window (960x560) the setup button is visible and
// works, even when the card has much more to say than fits.
test("setup_button_is_reachable_in_the_smallest_window", async ({ page }) => {
  await page.setViewportSize({ width: 960, height: 560 });
  await open(page, { step: "install_claude", after: "ready" });
  const button = page.getByRole("button", { name: "התקנה" });
  await expect(button).toBeInViewport();
  // A much longer card: it scrolls inside itself, and the composer stays on screen.
  await page.evaluate(() => {
    const card = document.getElementById("setup");
    const first = card.querySelector("p");
    for (let i = 0; i < 40; i++) card.insertBefore(Object.assign(document.createElement("p"), { textContent: `שורה ${i}` }), first);
  });
  const fits = await page.evaluate(() => {
    const card = document.getElementById("setup").getBoundingClientRect();
    return card.bottom <= window.innerHeight && document.documentElement.scrollHeight <= window.innerHeight;
  });
  expect(fits).toBe(true);
  await expect(page.locator("#input")).toBeInViewport();
  await button.scrollIntoViewIfNeeded();
  await expect(button).toBeInViewport();
  await button.click();
  expect((await called(page, "install_claude")).length).toBe(1);
  await expect(page.locator("#setup")).toBeHidden();
});

test("panels_scroll_in_the_smallest_window", async ({ page }) => {
  await page.setViewportSize({ width: 960, height: 560 });
  const many = Array.from({ length: 30 }, (_, i) => ({ name: `פרויקט ${i}`, folder: `/p/${i}`, session_id: `id-${i}`, started: false, free: false }));
  await page.addInitScript(STUB);
  await page.addInitScript(
    ([free, rest]) => {
      window.__script.projects = [free, ...rest];
    },
    [FREE, many]
  );
  await page.goto("/");
  await expect(page.locator("#project-list li")).toHaveCount(31);
  const last = page.locator("#project-list li").last().getByRole("button", { name: "פתיחה" });
  await last.scrollIntoViewIfNeeded();
  await expect(last).toBeInViewport();
  await expect(page.locator("#input")).toBeInViewport();
  const pageScrolls = await page.evaluate(() => document.documentElement.scrollHeight > window.innerHeight);
  expect(pageScrolls).toBe(false);
});
