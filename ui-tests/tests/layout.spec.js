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
  await open(page);
  await feed(page, "chat:event", { kind: "limits", five_hour: 0.28, seven_day: 0.15, resets_at: Math.floor(Date.now() / 1000) + 3600 });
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

test("folder_picker_fills_the_path_and_shows_the_project", async ({ page }) => {
  await page.addInitScript(() => {
    window.__opened = null;
    const base = window.__TAURI__;
    Object.defineProperty(window, "__TAURI__", {
      configurable: true,
      get: () => window.__tauriStub,
      set: (value) => {
        window.__tauriStub = value;
        value.dialog = { open: (options) => ((window.__opened = options), Promise.resolve("C:\\Projects\\בית כהן")) };
      },
    });
  });
  await open(page);
  await page.locator("#add-project").click();
  await expect(page.locator("#pick-folder")).toBeVisible();
  await page.locator("#pick-folder").click();
  await expect(page.locator("#add-path")).toHaveValue("C:\\Projects\\בית כהן");
  expect(await page.evaluate(() => window.__opened)).toEqual({ directory: true, multiple: false });
  await page.locator("#add-confirm").click();
  await expect(page.locator("#project-name")).toHaveText("בית כהן");
  await expect(page.locator("#crumb-project")).toHaveText("בית כהן");
});

test("pasting_a_path_works_without_a_picker", async ({ page }) => {
  await open(page);
  await page.locator("#add-project").click();
  await expect(page.locator("#pick-folder")).toBeHidden();
  await page.locator("#add-path").fill("/home/me/Projects/House");
  await page.locator("#add-confirm").click();
  await expect(page.locator("#project-name")).toHaveText("House");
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
