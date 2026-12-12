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

// The status line says one thing at a time (a shape and a word, never colour alone).
const STATUS_TEXT = {
  working: "Claude עובד",
  needs_you: "מחכה לאישור שלך",
  idle: "מוכן",
  done: "סיים",
  exited: "נעצר. אפשר לשלוח הודעה כדי להמשיך",
};
// The apps Claude can work in, as the status line names them.
const APP_NAMES = { autocad: "AutoCAD", rhino: "Rhino" };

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
  statusline: document.querySelector(".statusline"),
  light: document.getElementById("light"),
  lightText: document.getElementById("light-text"),
  stop: document.getElementById("stop"),
  log: document.getElementById("log"),
  ask: document.getElementById("ask"),
  askTitle: document.getElementById("ask-title"),
  askSummary: document.getElementById("ask-summary"),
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
/** Who spoke last in the log: Claude's name is shown once per run of its messages. */
let lastSpeaker = "";
/** The app Claude is working in now, and whether a turn has run (so "idle" reads as done). */
let workingApp = "";
let turnRan = false;

function scrollToEnd() {
  elements.log.scrollTop = elements.log.scrollHeight;
}

function addMessage(kind, text) {
  if (kind === "claude" && lastSpeaker !== "claude") elements.log.append(make("span", "speaker", "Claude"));
  lastSpeaker = kind;
  const bubble = make("div", `msg ${kind}`);
  bubble.append(make("p", null, text));
  // dir="auto": a Hebrew message reads right to left, an English one left to right.
  bubble.querySelector("p").setAttribute("dir", "auto");
  elements.log.append(bubble);
  scrollToEnd();
}

function addStep(id, tool) {
  lastSpeaker = "step";
  const app = Object.keys(APP_NAMES).find((name) => tool.toLowerCase().includes(name));
  if (app) workingApp = APP_NAMES[app];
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
    const paper = make("div", "picture-paper");
    const image = make("img");
    image.src = pictureSource(base64);
    image.alt = "תמונה של השרטוט";
    paper.append(image);
    figure.append(paper);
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
  elements.askTitle.textContent = `Claude רוצה ${labelFor(next.tool)}`;
  elements.askSummary.textContent = next.summary || "";
}

function answer(allow) {
  const request = asks.shift();
  showNextAsk();
  if (request) call("answer_permission", { id: request.id, allow });
}

function showStatus(status) {
  if (status === "working") turnRan = true;
  // After a turn, "idle" means Claude is done; before the first one it means ready.
  const shown = status === "idle" && turnRan ? "done" : status;
  elements.light.dataset.status = shown;
  elements.statusline.dataset.status = shown;
  const word = STATUS_TEXT[shown] || "";
  if (shown === "working" && workingApp) {
    const app = make("bdi", null, workingApp);
    elements.lightText.replaceChildren(`${word} ב-`, app);
  } else {
    elements.lightText.textContent = word;
  }
  if (shown !== "working") workingApp = "";
  // Stop is offered only while Claude is busy or waiting for the person.
  elements.stop.hidden = !(status === "working" || status === "needs_you");
}

// The app's "still no answer" line (chat.rs STILL_WAITING): it goes as soon as Claude answers.
const STILL_WAITING = "Claude עדיין לא ענה. אפשר לחכות עוד, או לעצור ולשלוח שוב.";

function handleEvent(event) {
  if (event.kind !== "limits" && event.kind !== "init" && elements.notice.textContent === STILL_WAITING) {
    elements.notice.hidden = true;
  }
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
    case "limits":
      showLimits(event);
      break;
    default:
      break;
  }
}

/** Fills one usage row: the words and the meter. `left` is a whole percent. */
function fillMeter(row, words, left) {
  row.hidden = false;
  row.querySelector(".usage-words").textContent = words;
  const meter = row.querySelector(".meter");
  meter.setAttribute("aria-valuenow", String(left));
  meter.setAttribute("aria-label", words);
  meter.toggleAttribute("data-low", left < 15);
  meter.querySelector(".meter-fill").style.setProperty("--left", `${left}%`);
}

/** The percent left of a window, from its used share (0 to 1, or already a percent). */
function percentLeft(used) {
  const share = used > 1 ? used / 100 : used;
  return Math.max(0, Math.min(100, Math.round((1 - share) * 100)));
}

function showLimits(event) {
  const five = document.getElementById("usage-five");
  const week = document.getElementById("usage-week");
  if (!five || !week) return;
  document.getElementById("usage-empty").hidden = true;
  fillMeter(five, `נשארו ${percentLeft(event.five_hour)}% מהמכסה ל-5 שעות`, percentLeft(event.five_hour));
  fillMeter(week, `נשארו ${percentLeft(event.seven_day)}% מהמכסה לשבוע`, percentLeft(event.seven_day));
  const reset = five.querySelector(".usage-reset");
  reset.hidden = !event.resets_at;
  if (event.resets_at) {
    const when = new Date(event.resets_at * 1000);
    const time = when.toLocaleTimeString("he-IL", { hour: "2-digit", minute: "2-digit" });
    const today = when.toDateString() === new Date().toDateString();
    const day = today ? "היום" : when.toLocaleDateString("he-IL", { weekday: "long" });
    reset.textContent = `מתחדשת ${day} ב-${time}`;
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

  // Another chat (the free chat or a project) is on screen now: start from a clean log.
  window.addEventListener("parti:chat-switched", () => {
    elements.log.replaceChildren();
    steps.clear();
    asks.length = 0;
    showNextAsk();
    lastSpeaker = "";
    turnRan = false;
    elements.notice.hidden = true;
    showStatus("unknown");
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
