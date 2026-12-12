// The chat screen against a fake event feed. Tauri's global API is stubbed before the page
// loads: invoke() records each command, and __feed() delivers an event the way Tauri does.
const { test, expect } = require("@playwright/test");

const STUB = () => {
  window.__calls = [];
  window.__listeners = {};
  window.__TAURI__ = {
    core: {
      invoke: (command, args) => {
        window.__calls.push({ command, args });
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

// Pictures are base64 text; this one is a 1x1 PNG.
const PNG_1X1 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

async function open(page) {
  await page.addInitScript(STUB);
  await page.goto("/");
}

function feed(page, name, payload) {
  return page.evaluate(([n, p]) => window.__feed(n, p), [name, payload]);
}

const PROGRAMMER_WORDS = /\b(MCP|JSON|python|port|stdin)\b/i;

test("chat_renders_hebrew_rtl", async ({ page }) => {
  await open(page);
  await feed(page, "chat:event", { kind: "text", text: "שלום, אפשר לעזור בשרטוט הזה?" });
  await feed(page, "chat:event", { kind: "text", text: "Here is the plan." });
  await page.locator("#input").fill("מה הגובה של הקיר?");
  await page.locator("#send").click();

  const hebrew = page.locator(".msg.claude p").first();
  await expect(hebrew).toHaveText("שלום, אפשר לעזור בשרטוט הזה?");
  await expect(hebrew).toHaveAttribute("dir", "auto");
  expect(await hebrew.evaluate((el) => el.matches(":dir(rtl)"))).toBe(true);

  const english = page.locator(".msg.claude p").nth(1);
  expect(await english.evaluate((el) => el.matches(":dir(ltr)"))).toBe(true);

  const sent = page.locator(".msg.user p");
  expect(await sent.evaluate((el) => el.matches(":dir(rtl)"))).toBe(true);
});

test("picture_shows_inline", async ({ page }) => {
  await open(page);
  await feed(page, "chat:event", { kind: "tool_use", id: "t1", name: "mcp__arch-apps__rhino_capture_view", input: {} });
  await feed(page, "chat:event", { kind: "tool_result", id: "t1", is_error: false, text: "", images: [PNG_1X1] });

  const image = page.locator("#log img");
  await expect(image).toHaveCount(1);
  await expect(image).toHaveAttribute("src", /^data:image\/png;base64,/);
  const loaded = await image.evaluate((img) => img.complete && img.naturalWidth > 0);
  expect(loaded).toBe(true);
});

test("ask_shows_two_buttons_with_plain_label", async ({ page }) => {
  await open(page);
  await feed(page, "chat:ask", {
    id: "abc123",
    tool: "mcp__arch-apps__rhino_run_python",
    summary: "להזיז את הקיר ב-50 ס\"מ",
  });

  await expect(page.locator("#ask")).toBeVisible();
  await expect(page.locator("#ask-text")).toContainText("לעשות שינוי ב-Rhino");
  await expect(page.locator("#ask-text")).toContainText("להזיז את הקיר");
  const buttons = page.locator("#ask .ask-buttons button");
  await expect(buttons).toHaveCount(2);
  await expect(buttons.nth(0)).toHaveText("לאשר");
  await expect(buttons.nth(1)).toHaveText("לא לאשר");

  await buttons.nth(0).click();
  const calls = (await page.evaluate(() => window.__calls)).filter((c) => !["apps_status", "setup_state", "list_projects", "current_chat", "mac_permissions"].includes(c.command));
  expect(calls).toEqual([{ command: "answer_permission", args: { id: "abc123", allow: true } }]);
  await expect(page.locator("#ask")).toBeHidden();
});

test("stop_button_calls_stop_turn", async ({ page }) => {
  await open(page);
  const stop = page.locator("#stop");
  await expect(stop).toBeHidden();

  await feed(page, "chat:status", "working");
  await expect(stop).toBeVisible();
  await stop.click();

  const calls = (await page.evaluate(() => window.__calls)).filter((c) => !["apps_status", "setup_state", "list_projects", "current_chat", "mac_permissions"].includes(c.command));
  expect(calls).toEqual([{ command: "stop_turn", args: undefined }]);
});

test("no_programmer_words", async ({ page }) => {
  await open(page);
  await feed(page, "chat:status", "needs_you");
  await feed(page, "chat:event", { kind: "text", text: "אני מסדר את השרטוט ומבקש את האישור שלך." });
  await feed(page, "chat:event", { kind: "tool_use", id: "t2", name: "mcp__arch-apps__rhino_run_python", input: {} });
  await feed(page, "chat:event", { kind: "tool_result", id: "t2", is_error: true, text: "", images: [] });
  await feed(page, "chat:ask", { id: "x", tool: "WebFetch", summary: "Claude מבקש לעשות שינוי בפרויקט שלך." });
  await feed(page, "chat:status", "exited");
  await page.locator("#input").fill("שלום");
  await page.locator("#send").click();

  const text = await page.locator("#app").innerText();
  expect(text).not.toMatch(PROGRAMMER_WORDS);
  expect(text).toContain("לא הושלם");
});

test("still_waiting_line_goes_when_the_reply_comes", async ({ page }) => {
  await open(page);
  await feed(page, "chat:notice", "Claude עדיין לא ענה. אפשר לחכות עוד, או לעצור ולשלוח שוב.");
  await expect(page.locator("#notice")).toBeVisible();
  await feed(page, "chat:event", { kind: "text", text: "הנה התשובה" });
  await expect(page.locator("#notice")).toBeHidden();
  // Any other line stays until the next message.
  await feed(page, "chat:notice", "Claude נעצר באמצע. נסו לשלוח שוב.");
  await feed(page, "chat:event", { kind: "text", text: "עוד" });
  await expect(page.locator("#notice")).toBeVisible();
});
