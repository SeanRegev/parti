// The apps panel: one row per app with a light, a word, and a Connect button when it helps.
// This version shows AutoCAD and Rhino only. The light is never the only signal: a word always
// stands next to it. Green means connected, nothing else.
(function () {
  const SHOWN_APPS = [
    { id: "autocad", name: "AutoCAD" },
    { id: "rhino", name: "Rhino" },
  ];
  const REFRESH_MS = 5000;
  const FAILURE_LINE = "משהו השתבש בחיבור. לחצו על חיבור כדי לנסות שוב.";
  // The keeper's states, the light's data-state, and the word beside the light.
  const WORDS = {
    connected: { light: "connected", word: "מחוברת" },
    needs_you: { light: "needs-you", word: "צריך דבר אחד ממך" },
    closed: { light: "closed", word: "סגורה" },
    not_installed: { light: "missing", word: "לא מותקנת" },
  };

  const panel = document.getElementById("apps");
  if (!panel) return;
  /** What each row shows now, by app id. */
  const shown = {};
  /** Apps with a Connect in progress: the row says so and the button waits. */
  const connecting = new Set();
  /** Apps Claude is working in right now (from the chat's tool uses), by app id. */
  const working = new Set();
  /** Tool-use ids in flight, to the app they work in. */
  const inFlight = new Map();

  function api() {
    return window.__TAURI__ && window.__TAURI__.core;
  }

  function make(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  // An older keeper may still send its English failure line: show the Hebrew one.
  const ENGLISH_FAILURE = /^Something went wrong connecting/;

  function failed() {
    return { state: "needs_you", step: FAILURE_LINE, document: "" };
  }

  function render() {
    panel.replaceChildren();
    for (const app of SHOWN_APPS) {
      const info = shown[app.id] || { state: "closed", step: "", document: "" };
      const state = WORDS[info.state] ? info.state : "closed";
      const row = make("div", "app-row p-card");
      row.dataset.app = app.id;
      row.dataset.state = WORDS[state].light;
      const light = make("span", "p-light");
      light.dataset.state = WORDS[state].light;
      if (state === "connected" && working.has(app.id)) light.dataset.working = "";
      light.setAttribute("aria-hidden", "true");
      const name = make("bdi", "app-name", app.name);
      name.setAttribute("dir", "ltr");
      const word = make("span", "app-word", WORDS[state].word);
      const text = make("span", "app-text");
      text.append(name, word);
      row.append(light, text);

      let detail = "";
      if (state === "connected") detail = info.document;
      else if (state === "needs_you" || state === "not_installed") detail = info.step;
      if (ENGLISH_FAILURE.test(detail)) detail = FAILURE_LINE;
      if (detail) {
        const line = make("span", "app-detail", detail);
        line.setAttribute("dir", "auto");
        row.append(line);
      }
      if (state === "needs_you" || state === "closed") {
        const busy = connecting.has(app.id);
        const button = make("button", "app-connect p-btn", busy ? "מתחבר…" : "חיבור");
        button.type = "button";
        button.disabled = busy;
        button.addEventListener("click", () => connect(app.id));
        row.append(button);
      }
      panel.append(row);
    }
  }

  function refresh() {
    const core = api();
    if (!core) return Promise.resolve();
    return core
      .invoke("apps_status")
      .then((apps) => {
        for (const app of SHOWN_APPS) {
          // An app being connected keeps the step line the person is following.
          if (connecting.has(app.id)) continue;
          shown[app.id] = (apps && apps[app.id]) || failed();
        }
      })
      .catch(() => {
        for (const app of SHOWN_APPS) if (!connecting.has(app.id)) shown[app.id] = failed();
      })
      .then(render);
  }

  function connect(id) {
    const core = api();
    if (!core || connecting.has(id)) return Promise.resolve();
    connecting.add(id);
    render();
    return core
      .invoke("connect_app", { app: id })
      .then((state) => {
        shown[id] = state || failed();
      })
      .catch(() => {
        shown[id] = failed();
      })
      .then(() => {
        connecting.delete(id);
        // Look again right away, so every light is true.
        return refresh();
      });
  }

  const events = window.__TAURI__ && window.__TAURI__.event;
  if (events) {
    // A step the person must do (for example a line to type in AutoCAD) arrives while waiting.
    events.listen("apps:step", (event) => {
      const payload = event.payload || {};
      if (payload.app && payload.state) {
        shown[payload.app] = payload.state;
        render();
      }
    });
  }

  // Claude working in an app: the light of that app breathes while its tool runs.
  function appOfTool(tool) {
    const name = String(tool || "").toLowerCase();
    return SHOWN_APPS.map((a) => a.id).find((id) => name.includes(id));
  }
  if (events) {
    events.listen("chat:event", (event) => {
      const e = event.payload || {};
      if (e.kind === "tool_use") {
        const id = appOfTool(e.name);
        if (id) {
          inFlight.set(e.id, id);
          working.add(id);
          render();
        }
      } else if (e.kind === "tool_result" && inFlight.has(e.id)) {
        inFlight.delete(e.id);
        working.clear();
        for (const id of inFlight.values()) working.add(id);
        render();
      }
    });
    events.listen("chat:status", (event) => {
      if (event.payload === "idle" || event.payload === "exited") {
        inFlight.clear();
        working.clear();
        render();
      }
    });
  }

  let timer = null;
  function sync() {
    if (document.visibilityState === "visible") {
      refresh();
      if (!timer) timer = setInterval(refresh, REFRESH_MS);
    } else if (timer) {
      clearInterval(timer);
      timer = null;
    }
  }
  document.addEventListener("visibilitychange", sync);
  render();
  sync();
})();
