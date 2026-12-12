// The drafting-paper look: where the panels sit, the approval card, the usage words, dark mode.
const { test, expect } = require("@playwright/test");
const fs = require("node:fs");
const path = require("node:path");

const SHOTS = process.env.PARTI_SHOTS || "";

const STUB = () => {
  window.__calls = [];
  window.__listeners = {};
  window.__script = { status: {} };
  window.__TAURI__ = {
    core: {
      invoke: (command, args) => {
        window.__calls.push({ command, args });
        if (command === "apps_status") return Promise.resolve(window.__script.status);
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

const PNG_1X1 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

async function open(page, status) {
  await page.addInitScript(STUB);
  if (status) await page.addInitScript((s) => (window.__script.status = s), status);
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto("/");
}
const feed = (page, name, payload) => page.evaluate(([n, p]) => window.__feed(n, p), [name, payload]);

async function box(page, selector) {
  return page.locator(selector).first().boundingBox();
}

test("layout_rtl_project_on_right", async ({ page }) => {
  await open(page);
  expect(await page.evaluate(() => document.documentElement.dir)).toBe("rtl");
  const start = await box(page, ".panel-start");
  const chat = await box(page, ".chat");
  const end = await box(page, ".panel-end");
  expect(start.x).toBeGreaterThan(chat.x);
  expect(chat.x).toBeGreaterThan(end.x);
  expect(start.x + start.width).toBeCloseTo(1280, 0);
  expect(await page.locator(".topbar").evaluate((el) => el.getBoundingClientRect().height)).toBe(52);
});

test("layout_ltr_project_on_left", async ({ page }) => {
  await open(page);
  await page.evaluate(() => {
    document.documentElement.dir = "ltr";
    document.documentElement.lang = "en";
  });
  const start = await box(page, ".panel-start");
  const chat = await box(page, ".chat");
  const end = await box(page, ".panel-end");
  expect(start.x).toBe(0);
  expect(chat.x).toBeGreaterThan(start.x);
  expect(end.x).toBeGreaterThan(chat.x);
  expect(end.x + end.width).toBeCloseTo(1280, 0);
});

test("layout_works_down_to_960_wide", async ({ page }) => {
  await open(page);
  await page.setViewportSize({ width: 960, height: 640 });
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth);
  expect(overflow).toBe(false);
  expect((await box(page, ".chat")).width).toBeGreaterThan(380);
});

test("approval_card_has_both_buttons_same_size", async ({ page }) => {
  await open(page);
  await feed(page, "chat:ask", { id: "a1", tool: "mcp__arch-apps__autocad_run_lisp", summary: "לשנות שמות של 9 שכבות" });
  const approve = await box(page, "#approve");
  const deny = await box(page, "#deny");
  expect(approve.width).toBeCloseTo(deny.width, 1);
  expect(approve.height).toBeCloseTo(deny.height, 1);
  expect(approve.height).toBeGreaterThanOrEqual(44);
  await expect(page.locator("#ask > header")).toContainText("צריך את האישור שלך");
  await expect(page.locator("#ask")).toContainText("נשמרת גרסה קודם");
  if (SHOTS) await page.locator("#ask").screenshot({ path: path.join(SHOTS, "approval-card.png") });
});

test("usage_meter_has_words", async ({ page }) => {
  // A fixed morning, so "in an hour" is always today (late in the evening it was tomorrow).
  const morning = new Date(2026, 5, 1, 10, 0, 0);
  await page.clock.setFixedTime(morning);
  await open(page);
  await feed(page, "chat:event", { kind: "limits", five_hour: 0.28, seven_day: 0.15, resets_at: Math.floor(morning.getTime() / 1000) + 3600 });
  const five = page.locator("#usage-five");
  await expect(five.locator(".usage-words")).toHaveText("נשארו 72% מהמכסה ל-5 שעות");
  const meter = five.locator('[role="meter"]');
  await expect(meter).toHaveAttribute("aria-valuenow", "72");
  await expect(meter).toHaveAttribute("aria-label", "נשארו 72% מהמכסה ל-5 שעות");
  const fill = await meter.locator(".meter-fill").evaluate((el) => el.getBoundingClientRect().width / el.parentElement.getBoundingClientRect().width);
  expect(fill).toBeCloseTo(0.72, 1);
  await expect(page.locator("#usage-week .usage-words")).toHaveText("נשארו 85% מהמכסה לשבוע");
  await expect(five.locator(".usage-reset")).toContainText("מתחדשת היום ב-");
});

test("dark_mode_keeps_pictures_white", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "dark" });
  await open(page);
  await feed(page, "chat:event", { kind: "tool_use", id: "t1", name: "mcp__arch-apps__rhino_capture_view", input: {} });
  await feed(page, "chat:event", { kind: "tool_result", id: "t1", is_error: false, text: "", images: [PNG_1X1] });
  const bg = (sel) => page.locator(sel).evaluate((el) => getComputedStyle(el).backgroundColor);
  expect(await bg("body")).not.toBe("rgb(255, 255, 255)");
  expect(await bg(".picture-paper")).toBe("rgb(255, 255, 255)");
  expect(await bg(".picture img")).toBe("rgb(255, 255, 255)");
  expect(await page.locator(".picture img").evaluate((el) => getComputedStyle(el).filter)).toBe("none");
});

test("data_theme_forces_light_and_dark", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "dark" });
  await open(page);
  const bg = () => page.locator("body").evaluate((el) => getComputedStyle(el).backgroundColor);
  const dark = await bg();
  await page.evaluate(() => (document.documentElement.dataset.theme = "light"));
  expect(await bg()).toBe("rgb(242, 241, 236)");
  await page.evaluate(() => (document.documentElement.dataset.theme = "dark"));
  expect(await bg()).toBe(dark);
});

test("keeper_failure_line_is_hebrew", async ({ page }) => {
  await open(page, {
    autocad: { state: "needs_you", step: "Something went wrong connecting. Click Connect to try again.", document: "" },
    rhino: { state: "closed", step: "", document: "" },
  });
  const row = page.locator(".app-row").first();
  await expect(row).toContainText("משהו השתבש בחיבור");
  await expect(row).not.toContainText("Something went wrong");
});

test("fonts_are_bundled_and_load", async ({ page }) => {
  await open(page);
  const loaded = await page.evaluate(async () => {
    await document.fonts.load('400 15px "IBM Plex Sans Hebrew"', "שלום");
    await document.fonts.load('600 17px "IBM Plex Sans"', "Parti");
    return [...document.fonts].filter((f) => f.status === "loaded").map((f) => f.family);
  });
  expect(loaded).toContain("IBM Plex Sans Hebrew");
  expect(loaded).toContain("IBM Plex Sans");
  for (const file of ["OFL.txt", "plex-sans-hebrew-400.woff2", "plex-mono-400.woff2"]) {
    expect(fs.existsSync(path.join(__dirname, "..", "..", "ui", "fonts", file))).toBe(true);
  }
});

const PROJECT_STUB = () => {
  const free = { name: "שיחה חופשית", folder: "/Users/dana/Documents/Parti", session_id: "free", started: false, free: true };
  window.__projects = [free];
  window.__current = "free";
  const real = window.__TAURI__.core.invoke;
  window.__TAURI__.core.invoke = (command, args) => {
    if (command === "list_projects") return Promise.resolve(window.__projects);
    if (command === "current_chat") return Promise.resolve(window.__current);
    if (command === "add_project") {
      const name = args.folder.split(/[\\/]/).filter(Boolean).pop();
      const project = { name, folder: args.folder, session_id: "id-1", started: false, free: false };
      window.__projects = [...window.__projects, project];
      window.__current = project.session_id;
      window.__calls.push({ command, args });
      return Promise.resolve(project);
    }
    return real(command, args);
  };
};

test("folder_picker_adds_a_real_project_and_opens_it", async ({ page }) => {
  await page.addInitScript(STUB);
  await page.addInitScript(() => {
    window.__opened = null;
    window.__TAURI__.dialog = { open: (options) => ((window.__opened = options), Promise.resolve("C:\\Projects\\בית כהן")) };
  });
  await page.addInitScript(PROJECT_STUB);
  await page.goto("/");
  await expect(page.locator("#project-title")).toHaveText("שיחה חופשית");
  await expect(page.locator("#pick-folder")).toBeVisible();
  await page.locator("#pick-folder").click();
  expect(await page.evaluate(() => window.__opened)).toMatchObject({ directory: true, multiple: false });
  await expect(page.locator(".project-name")).toHaveText(["שיחה חופשית", "בית כהן"]);
  const added = await page.evaluate(() => window.__calls.filter((c) => c.command === "add_project"));
  expect(added[0].args).toEqual({ folder: "C:\\Projects\\בית כהן" });
  // Picking is enough: the chat is the project now, without another click.
  await expect(page.locator("#project-title")).toHaveText("בית כהן");
  await expect(page.locator("#crumb-project")).toHaveText("בית כהן");
});

test("pasting_a_path_works_too", async ({ page }) => {
  await page.addInitScript(STUB);
  await page.addInitScript(PROJECT_STUB);
  await page.goto("/");
  await page.locator("#project-folder").fill("/home/me/Projects/House");
  await page.getByRole("button", { name: "הוספת פרויקט" }).click();
  await expect(page.locator(".project-name").nth(1)).toHaveText("House");
  await expect(page.locator("#project-title")).toHaveText("House");
});

test("setup_card_is_a_card_in_the_chat_column", async ({ page }) => {
  await page.addInitScript(STUB);
  await page.addInitScript(() => {
    const real = window.__TAURI__.core.invoke;
    window.__TAURI__.core.invoke = (c, a) => (c === "setup_state" ? Promise.resolve("install_claude") : real(c, a));
  });
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto("/");
  const setup = page.locator("#setup");
  await expect(setup).toBeVisible();
  expect(await setup.evaluate((el) => el.classList.contains("p-card"))).toBe(true);
  const card = await setup.boundingBox();
  const chat = await page.locator(".chat").boundingBox();
  expect(card.x).toBeGreaterThanOrEqual(chat.x);
  expect(card.x + card.width).toBeLessThanOrEqual(chat.x + chat.width);
  if (SHOTS) await page.screenshot({ path: path.join(SHOTS, "setup-he-light.png") });
});

test("status_line_names_the_app_and_ends_in_done_or_stopped", async ({ page }) => {
  await open(page);
  await feed(page, "chat:event", { kind: "tool_use", id: "t1", name: "mcp__arch-apps__autocad_run_lisp", input: {} });
  await feed(page, "chat:status", "working");
  await expect(page.locator("#light-text")).toHaveText("Claude עובד ב-AutoCAD");
  await expect(page.locator("#light")).toHaveAttribute("data-status", "working");
  await feed(page, "chat:status", "needs_you");
  await expect(page.locator("#light-text")).toHaveText("מחכה לאישור שלך");
  await feed(page, "chat:status", "idle");
  await expect(page.locator("#light-text")).toHaveText("סיים");
  await feed(page, "chat:status", "exited");
  await expect(page.locator("#light")).toHaveAttribute("data-status", "exited");
});

test("screenshots", async ({ page }) => {
  test.skip(!SHOTS, "set PARTI_SHOTS to a folder to take the design screenshots");
  fs.mkdirSync(SHOTS, { recursive: true });
  const status = {
    autocad: { state: "connected", step: "", document: "קומת-קרקע.dwg" },
    rhino: { state: "needs_you", step: "בחלון של Rhino שקפץ, לחצו Load. אחר כך זה יתחבר לבד.", document: "" },
  };
  const fill = async () => {
    await feed(page, "chat:event", { kind: "text", text: "סדר לי את שמות השכבות בתוכנית של קומת הקרקע לפי התקן של המשרד, והראה לי איך זה נראה." });
    await feed(page, "chat:event", { kind: "tool_use", id: "t1", name: "mcp__arch-apps__autocad_open", input: {} });
    await feed(page, "chat:event", { kind: "tool_result", id: "t1", is_error: false, text: "", images: [PNG_1X1] });
    await feed(page, "chat:event", { kind: "text", text: "מצאתי 9 שכבות שהשם שלהן לא לפי התקן, למשל WALLS_old ו-Layer1. כך נראית התוכנית עכשיו:" });
    await feed(page, "chat:ask", { id: "a1", tool: "mcp__arch-apps__autocad_run_lisp", summary: "לשנות שמות של 9 שכבות: WALLS_old ל-A-WALL, Layer1 ל-A-FURN, doors new ל-A-DOOR ועוד 6." });
    await feed(page, "chat:event", { kind: "tool_use", id: "t2", name: "mcp__arch-apps__autocad_run_lisp", input: {} });
    await feed(page, "chat:status", "needs_you");
    await feed(page, "chat:event", { kind: "limits", five_hour: 0.28, seven_day: 0.15, resets_at: Math.floor(Date.now() / 1000) + 5400 });
  };
  await open(page, status);
  await fill();
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(SHOTS, "main-he-light.png") });
  await page.emulateMedia({ colorScheme: "dark" });
  await page.waitForTimeout(400); // let the button colour transition finish
  await page.screenshot({ path: path.join(SHOTS, "main-he-dark.png") });
  await page.emulateMedia({ colorScheme: "light" });
  await page.evaluate(() => {
    document.documentElement.dir = "ltr";
    document.documentElement.lang = "en";
  });
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(SHOTS, "main-en-light.png") });
});
