// The apps panel against a fake Tauri: invoke() answers apps_status and connect_app from
// window.__script, and records every command.
const { test, expect } = require("@playwright/test");

const STUB = () => {
  window.__calls = [];
  window.__listeners = {};
  window.__script = { status: {}, connect: {} };
  window.__TAURI__ = {
    core: {
      invoke: (command, args) => {
        window.__calls.push({ command, args });
        if (command === "apps_status") return Promise.resolve(window.__script.status);
        if (command === "mac_permissions") return Promise.resolve(window.__script.permissions || []);
        if (command === "connect_app") {
          return new Promise((resolve) => {
            window.__finishConnect = () => resolve(window.__script.connect);
          });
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
};

const ALL_CLOSED = {
  autocad: { state: "closed", step: "", document: "" },
  rhino: { state: "closed", step: "", document: "" },
  revit: { state: "connected", step: "", document: "x.rvt" },
};

async function open(page, status) {
  await page.addInitScript(STUB);
  await page.addInitScript((s) => {
    window.__script.status = s;
  }, status);
  await page.goto("/");
}

test("panel_shows_autocad_and_rhino_only_in_p1", async ({ page }) => {
  await open(page, ALL_CLOSED);
  const rows = page.locator(".app-row");
  await expect(rows).toHaveCount(2);
  await expect(rows.nth(0)).toContainText("AutoCAD");
  await expect(rows.nth(1)).toContainText("Rhino");
  await expect(page.locator("#apps")).not.toContainText("Revit");
  await expect(rows.nth(0)).toContainText("סגורה");
  await expect(rows.nth(0).locator(".app-connect")).toBeVisible();
});

test("green_only_when_connected", async ({ page }) => {
  await open(page, {
    autocad: { state: "connected", step: "", document: "plan.dwg" },
    rhino: { state: "needs_you", step: "פתחו את Rhino", document: "" },
  });
  const stateOf = (row) => row.locator(".p-light").getAttribute("data-state");
  const connected = page.locator(".app-row").nth(0);
  await expect(connected).toContainText("מחוברת");
  await expect(connected).toContainText("plan.dwg");
  await expect(connected.locator(".app-connect")).toHaveCount(0);
  expect(await stateOf(connected)).toBe("connected");

  const waiting = page.locator(".app-row").nth(1);
  await expect(waiting).toContainText("צריך דבר אחד ממך");
  await expect(waiting).toContainText("פתחו את Rhino");
  await expect(waiting.locator(".app-connect")).toBeVisible();
  expect(await stateOf(waiting)).toBe("needs-you");

  // Closed and not installed are never "connected", and each has its word.
  await page.evaluate(() => {
    window.__script.status = {
      autocad: { state: "closed", step: "", document: "" },
      rhino: { state: "not_installed", step: "Rhino לא מותקן", document: "" },
    };
    document.dispatchEvent(new Event("visibilitychange"));
  });
  const closed = page.locator(".app-row").nth(0);
  const missing = page.locator(".app-row").nth(1);
  await expect(missing).toContainText("לא מותקנת");
  await expect(closed).toContainText("סגורה");
  expect(await stateOf(closed)).toBe("closed");
  expect(await stateOf(missing)).toBe("missing");
  await expect(missing.locator(".app-connect")).toHaveCount(0);
});

test("working_light_follows_the_apps_tool_use", async ({ page }) => {
  await open(page, {
    autocad: { state: "connected", step: "", document: "" },
    rhino: { state: "connected", step: "", document: "" },
  });
  const feed = (name, payload) =>
    page.evaluate(([n, p]) => window.__listeners[n].forEach((h) => h({ payload: p })), [name, payload]);
  const light = (i) => page.locator(".app-row").nth(i).locator(".p-light");
  await feed("chat:event", { kind: "tool_use", id: "t1", name: "mcp__arch-apps__rhino_run_python", input: {} });
  await expect(light(1)).toHaveAttribute("data-working", "");
  await expect(light(0)).not.toHaveAttribute("data-working", "");
  await feed("chat:event", { kind: "tool_result", id: "t1", is_error: false, text: "", images: [] });
  await expect(light(1)).not.toHaveAttribute("data-working", "");
  await feed("chat:event", { kind: "tool_use", id: "t2", name: "mcp__arch-apps__autocad_run_lisp", input: {} });
  await expect(light(0)).toHaveAttribute("data-working", "");
  await feed("chat:status", "idle");
  await expect(light(0)).not.toHaveAttribute("data-working", "");
});

test("connect_shows_step_then_turns_green_and_refreshes", async ({ page }) => {
  await open(page, ALL_CLOSED);
  await page.locator(".app-row").nth(0).locator(".app-connect").click();
  await expect(page.locator(".app-connect").first()).toBeDisabled();
  await page.evaluate(() =>
    window.__listeners["apps:step"][0]({
      payload: {
        app: "autocad",
        state: { state: "needs_you", step: "הקלידו ARCHLIVE ב-AutoCAD", document: "" },
      },
    })
  );
  await expect(page.locator(".app-row").nth(0)).toContainText("הקלידו ARCHLIVE ב-AutoCAD");
  const before = await page.evaluate(
    () => window.__calls.filter((c) => c.command === "apps_status").length
  );
  await page.evaluate(() => {
    window.__script.connect = { state: "connected", step: "", document: "plan.dwg" };
    window.__script.status = {
      autocad: { state: "connected", step: "", document: "plan.dwg" },
      rhino: { state: "closed", step: "", document: "" },
    };
    window.__finishConnect();
  });
  await expect(page.locator(".app-row").nth(0)).toContainText("מחוברת");
  const calls = await page.evaluate(() => window.__calls);
  expect(calls.some((c) => c.command === "connect_app" && c.args.app === "autocad")).toBe(true);
  expect(calls.filter((c) => c.command === "apps_status").length).toBeGreaterThan(before);
});

test("status_failure_shows_the_plain_line", async ({ page }) => {
  await page.addInitScript(STUB);
  await page.addInitScript(() => {
    window.__TAURI__.core.invoke = () => Promise.reject(new Error("boom"));
  });
  await page.goto("/");
  await expect(page.locator(".app-row").nth(0)).toContainText("משהו השתבש בחיבור");
  await expect(page.locator(".app-row").nth(0).locator(".app-connect")).toBeVisible();
});

test("refreshes_every_five_seconds_only_while_visible", async ({ page }) => {
  await page.clock.install();
  await open(page, ALL_CLOSED);
  const count = () =>
    page.evaluate(() => window.__calls.filter((c) => c.command === "apps_status").length);
  const start = await count();
  await page.clock.runFor(5100);
  expect(await count()).toBeGreaterThan(start);
  // Hidden: the timer stops.
  await page.evaluate(() => {
    Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true });
    document.dispatchEvent(new Event("visibilitychange"));
  });
  const hidden = await count();
  await page.clock.runFor(16000);
  expect(await count()).toBe(hidden);
});

const MAC_PERMISSIONS = [
  { id: "screen-recording", title: "צילום מסך", why: "לתמונות מ-AutoCAD", url: "x" },
  { id: "automation", title: "שליטה בתוכנות", why: "לעבודה ב-Illustrator, InDesign ו-Photoshop", url: "y" },
];

async function openMac(page, status, permissions) {
  await page.addInitScript(STUB);
  await page.addInitScript(
    ([s, p]) => {
      window.__script.status = s;
      window.__script.permissions = p;
    },
    [status, permissions]
  );
  await page.goto("/");
}

test("mac_permissions_are_a_small_section_that_opens_the_setting", async ({ page }) => {
  await openMac(page, ALL_CLOSED, MAC_PERMISSIONS);
  const section = page.locator("#mac-perms");
  await expect(section).toBeVisible();
  await expect(section).toContainText("הרשאות במחשב");
  await expect(section.locator(".perm-line")).toHaveCount(2);
  await expect(section.locator("img, .perm-picture")).toHaveCount(0);
  await section.locator('[data-permission="screen-recording"]').getByRole("button", { name: "פתיחת ההגדרה" }).click();
  const calls = await page.evaluate(() => window.__calls.filter((c) => c.command === "open_setting"));
  expect(calls[0].args).toEqual({ id: "screen-recording" });
});

test("no_permissions_section_off_the_mac", async ({ page }) => {
  await openMac(page, ALL_CLOSED, []);
  await expect(page.locator(".app-row")).toHaveCount(2);
  await expect(page.locator("#mac-perms")).toBeHidden();
});

test("adobe_app_that_needs_you_offers_the_automation_setting_on_mac", async ({ page }) => {
  const status = {
    ...ALL_CLOSED,
    photoshop: { state: "needs_you", step: "אשרו ל-Parti לשלוט ב-Photoshop", document: "" },
    illustrator: { state: "not_installed", step: "", document: "" },
  };
  await openMac(page, status, MAC_PERMISSIONS);
  const row = page.locator('.app-row[data-app="photoshop"]');
  await expect(row).toBeVisible();
  await expect(page.locator('.app-row[data-app="illustrator"]')).toHaveCount(0);
  await row.getByRole("button", { name: "פתיחת ההגדרה" }).click();
  const calls = await page.evaluate(() => window.__calls.filter((c) => c.command === "open_setting"));
  expect(calls[0].args).toEqual({ id: "automation" });
  // AutoCAD and Rhino have no such button.
  await expect(page.locator('.app-row[data-app="autocad"] .app-setting')).toHaveCount(0);
});

test("adobe_app_off_the_mac_has_no_setting_button", async ({ page }) => {
  const status = { ...ALL_CLOSED, photoshop: { state: "needs_you", step: "x", document: "" } };
  await openMac(page, status, []);
  await expect(page.locator('.app-row[data-app="photoshop"]')).toBeVisible();
  await expect(page.locator(".app-setting")).toHaveCount(0);
});
