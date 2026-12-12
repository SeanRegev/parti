// First-run setup (install Claude, sign in) and the chats list: the free chat first, then the
// projects. Plain words only. An unknown answer from setup_state counts as "ready", so the chat is
// never blocked. Nothing about the Mac permissions is here: they never block (see status.js).
(function () {
  const STEPS = {
    install_claude: {
      title: "בואו נכין הכול",
      text: "קודם צריך להתקין את Claude. זה לוקח כדקה, ואין צורך לעשות שום דבר.",
      button: "התקנה",
      command: "install_claude",
    },
    sign_in: {
      title: "התחברות",
      text: "נפתח לכם דף באינטרנט. התחברו לחשבון Claude שלכם וחזרו לכאן.",
      button: "התחברות",
      command: "sign_in",
    },
  };
  const FREE_CHAT = "שיחה חופשית";
  const PICK_FAILED = "לא הצלחנו לפתוח את בחירת התיקייה. אפשר להדביק את מיקום התיקייה למטה.";
  const panel = document.getElementById("setup");
  const list = document.getElementById("project-list");
  const form = document.getElementById("project-add");
  const folder = document.getElementById("project-folder");
  const notice = document.getElementById("project-notice");
  const pick = document.getElementById("pick-folder");
  const title = document.getElementById("project-title");
  const crumb = document.getElementById("crumb-project");
  /** The session id of the chat on screen ("" until the list has loaded). */
  let current = "";

  function api() {
    return window.__TAURI__ && window.__TAURI__.core;
  }
  function call(command, args) {
    const core = api();
    return core ? core.invoke(command, args) : Promise.resolve();
  }
  function make(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }
  function say(node, text) {
    if (!node) return;
    node.textContent = text || "";
    node.hidden = !text;
  }

  function showStep(step) {
    if (!panel) return;
    panel.replaceChildren();
    const info = STEPS[step];
    if (!info) {
      panel.hidden = true;
      return;
    }
    panel.hidden = false;
    const error = make("p", "notice");
    error.setAttribute("role", "alert");
    error.hidden = true;
    const button = make("button", "p-btn p-btn--primary", info.button);
    button.type = "button";
    button.addEventListener("click", () => {
      button.disabled = true;
      say(error, "");
      call(info.command)
        .then(refresh)
        .catch((e) => {
          say(error, String(e));
          button.disabled = false;
        });
    });
    panel.append(make("h2", "", info.title), make("p", "", info.text), button, error);
  }

  function refresh() {
    return call("setup_state").then(showStep);
  }

  function nameOf(project) {
    return project.free ? FREE_CHAT : project.name;
  }

  /** Shows `project` as the chat on screen. A different chat than before clears the chat log. */
  function showCurrent(project) {
    const switched = Boolean(current) && project.session_id !== current;
    current = project.session_id;
    if (list) {
      list.querySelectorAll("li").forEach((li) => {
        if (li.dataset.session === current) li.setAttribute("aria-current", "true");
        else li.removeAttribute("aria-current");
      });
    }
    if (title) title.textContent = nameOf(project);
    if (crumb) crumb.textContent = nameOf(project);
    if (switched) window.dispatchEvent(new CustomEvent("parti:chat-switched"));
  }

  function openChat(project) {
    if (project.session_id === current) return Promise.resolve();
    say(notice, "");
    return call("open_project", { sessionId: project.session_id })
      .then(() => showCurrent(project))
      .catch((e) => say(notice, String(e)));
  }

  function renderProjects(projects) {
    if (!list) return;
    list.replaceChildren();
    projects.forEach((project) => {
      const row = make("li", "p-card");
      row.dataset.session = project.session_id;
      if (project.free) row.classList.add("free-chat");
      const name = make("span", "project-name", nameOf(project));
      name.dir = "auto";
      const open = make("button", "p-btn", "פתיחה");
      open.type = "button";
      open.addEventListener("click", () => openChat(project));
      row.append(name, open);
      if (!project.free) {
        const remove = make("button", "p-btn p-btn--quiet", "הסרה מהרשימה");
        remove.type = "button";
        remove.title = "התיקייה והקבצים נשארים במקומם";
        remove.addEventListener("click", () => {
          // Removing the open project brings the free chat back (the app switches to it).
          call("remove_project", { sessionId: project.session_id })
            .then(loadProjects)
            .catch((e) => say(notice, String(e)));
        });
        row.append(remove);
      }
      list.append(row);
    });
  }

  /** Lists the chats and shows the one the app has open. */
  function loadProjects() {
    return Promise.all([call("list_projects"), call("current_chat")]).then(([projects, chat]) => {
      projects = projects || [];
      renderProjects(projects);
      const open = projects.find((p) => p.session_id === chat) || projects.find((p) => p.free);
      if (open) showCurrent(open);
    });
  }

  /** Adds the folder as a project; the app switches the chat to it. */
  function addFolder(path) {
    say(notice, "");
    return call("add_project", { folder: path })
      .then(() => {
        if (folder) folder.value = "";
        return loadProjects();
      })
      .catch((e) => say(notice, String(e)));
  }

  // The system's folder picker. The dialog's own script is used when it is there; otherwise the
  // same command is called directly, so the button never depends on that script having loaded.
  function pickFolder() {
    const dialog = window.__TAURI__ && window.__TAURI__.dialog;
    const options = { directory: true, multiple: false, title: "בחירת תיקיית פרויקט" };
    if (dialog && dialog.open) return Promise.resolve(dialog.open(options));
    return call("plugin:dialog|open", { options });
  }
  if (pick && api()) {
    pick.hidden = false;
    pick.addEventListener("click", () => {
      pick.disabled = true;
      // The picker answers with the folder, or nothing when the person cancels.
      pickFolder()
        .then(
          (chosen) => (typeof chosen === "string" && chosen ? addFolder(chosen) : undefined),
          () => say(notice, PICK_FAILED)
        )
        .then(() => {
          pick.disabled = false;
        });
    });
  }

  if (form) {
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      const value = folder.value.trim();
      if (value) addFolder(value);
    });
  }

  // The app found Claude missing or signed out: look at the setup again, so its card comes back.
  const events = window.__TAURI__ && window.__TAURI__.event;
  if (events) events.listen("setup:check", () => refresh());

  refresh();
  loadProjects();
})();
