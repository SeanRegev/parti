// The chat screen: messages, pictures, the approval prompt and the Stop button.
// Talks to the Rust core through Tauri's global API (withGlobalTauri). Plain words only: the
// person never sees tool names, JSON or anything from the terminal.

// Plain labels for the tools Claude may use. The keys are the arch-apps tool names without
// the connection prefix, plus Claude's own built-in tools.
const TOOL_LABELS = {
  rhino_run_python: "לעשות שינוי ב-Rhino",
  rhino_run_command: "להפעיל פקודה ב-Rhino",
  rhino_open: "לפתוח קובץ ב-Rhino",
  autocad_run_commands: "לעשות שינוי ב-AutoCAD",
  autocad_run_lisp: "לעשות שינוי ב-AutoCAD",
  autocad_open: "לפתוח קובץ ב-AutoCAD",
  autocad_end_live: "לסיים מצב חי ב-AutoCAD",
  revit_run_python: "לעשות שינוי ב-Revit",
  revit_set_parameters: "לשנות פרמטרים ב-Revit",
  adobe_run_script: "לעשות שינוי באדובי",
  adobe_open: "לפתוח קובץ באדובי",
  backup_file: "לשמור עותק של קובץ",
  install_addons: "להתקין תוספת",
  open_app: "לפתוח תוכנה",
  project_folder: "לסדר את תיקיית הפרויקט",
  project_save: "לשמור גרסה של הפרויקט",
  project_versions: "לשנות גרסאות של הפרויקט",
  ToolSearch: "לחפש את הכלים הנכונים",
  Read: "לקרוא קובץ",
  Glob: "לחפש קבצים",
  Grep: "לחפש בתוך קבצים",
  WebSearch: "לחפש באינטרנט",
  WebFetch: "לפתוח דף באינטרנט",
  Task: "לתת משימה למשנה",
  Skill: "להפעיל יכולת נוספת",
};
const FALLBACK_TOOL_LABEL = "לעבוד על הפרויקט";
const ARCH_APPS_PREFIX = "mcp__arch-apps__";

const STATUS_TEXT = {
  working: "עובד על זה",
  needs_you: "מחכה לאישור שלך",
  idle: "מוכן",
  exited: "הסתיים. אפשר לשלוח הודעה כדי להמשיך",
};

/** The plain label for a tool name as Claude reports it. */
function labelFor(tool) {
  const name = tool.startsWith(ARCH_APPS_PREFIX) ? tool.slice(ARCH_APPS_PREFIX.length) : tool;
  return TOOL_LABELS[name] || FALLBACK_TOOL_LABEL;
}

/** The data address for a picture, from its base64 text (PNG or JPEG). */
function pictureSource(base64) {
  const type = base64.startsWith("/9j/") ? "image/jpeg" : "image/png";
  return `data:${type};base64,${base64}`;
}

function make(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

/** Calls the Rust core. Errors show as one plain line. */
function call(command, args) {
  const api = window.__TAURI__ && window.__TAURI__.core;
  if (!api) return Promise.resolve();
  return api.invoke(command, args).catch((error) => showNotice(String(error)));
}

/** Listens for a Tauri event. */
function listen(name, handler) {
  const api = window.__TAURI__ && window.__TAURI__.event;
  if (api) api.listen(name, (event) => handler(event.payload));
}

const elements = {
  light: document.getElementById("light"),
  lightText: document.getElementById("light-text"),
  stop: document.getElementById("stop"),
  log: document.getElementById("log"),
  ask: document.getElementById("ask"),
  askText: document.getElementById("ask-text"),
  approve: document.getElementById("approve"),
  deny: document.getElementById("deny"),
  notice: document.getElementById("notice"),
  compose: document.getElementById("compose"),
  input: document.getElementById("input"),
};

/** The approvals waiting for an answer, oldest first. The first one is on screen. */
const asks = [];
/** Steps by tool-use id, so a result finds its step. */
const steps = new Map();

function scrollToEnd() {
  elements.log.scrollTop = elements.log.scrollHeight;
}

function addMessage(kind, text) {
  const bubble = make("div", `msg ${kind}`);
  bubble.append(make("p", null, text));
  // dir="auto": a Hebrew message reads right to left, an English one left to right.
  bubble.querySelector("p").setAttribute("dir", "auto");
  elements.log.append(bubble);
  scrollToEnd();
}

function addStep(id, tool) {
  const step = make("div", "step pending");
  step.append(make("span", "step-label", labelFor(tool)));
  step.querySelector(".step-label").setAttribute("dir", "auto");
  steps.set(id, step);
  elements.log.append(step);
  scrollToEnd();
}

function finishStep(id, isError) {
  const step = steps.get(id);
  if (!step) return;
  step.classList.remove("pending");
  step.classList.add(isError ? "failed" : "done");
  if (isError) step.append(make("span", "step-result", "לא הושלם"));
  steps.delete(id);
}

function addPictures(images) {
  for (const base64 of images) {
    const figure = make("figure", "picture");
    const image = make("img");
    image.src = pictureSource(base64);
    image.alt = "תמונה של השרטוט";
    figure.append(image);
    elements.log.append(figure);
  }
  scrollToEnd();
}

function showNotice(text) {
  elements.notice.textContent = text;
  elements.notice.hidden = false;
}

function showNextAsk() {
  const next = asks[0];
  elements.ask.hidden = !next;
  if (!next) return;
  elements.askText.textContent = `${labelFor(next.tool)}. ${next.summary}`;
}

function answer(allow) {
  const request = asks.shift();
  showNextAsk();
  if (request) call("answer_permission", { id: request.id, allow });
}

function showStatus(status) {
  elements.light.dataset.status = status;
  elements.lightText.textContent = STATUS_TEXT[status] || "";
  // Stop is offered only while Claude is busy or waiting for the person.
  elements.stop.hidden = !(status === "working" || status === "needs_you");
}

function handleEvent(event) {
  switch (event.kind) {
    case "text":
      addMessage("claude", event.text);
      break;
    case "tool_use":
      addStep(event.id, event.name);
      break;
    case "tool_result":
      finishStep(event.id, event.is_error);
      if (event.images && event.images.length) addPictures(event.images);
      break;
    default:
      break;
  }
}

function init() {
  listen("chat:event", handleEvent);
  listen("chat:status", showStatus);
  listen("chat:notice", showNotice);
  listen("chat:ask", (request) => {
    asks.push(request);
    if (asks.length === 1) showNextAsk();
  });

  elements.approve.addEventListener("click", () => answer(true));
  elements.deny.addEventListener("click", () => answer(false));
  elements.stop.addEventListener("click", () => call("stop_turn"));

  elements.input.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      elements.compose.requestSubmit();
    }
  });
  elements.compose.addEventListener("submit", (event) => {
    event.preventDefault();
    const text = elements.input.value.trim();
    if (!text) return;
    addMessage("user", text);
    elements.input.value = "";
    elements.notice.hidden = true;
    call("send_message", { text });
  });
  showStatus("unknown");
}

init();
