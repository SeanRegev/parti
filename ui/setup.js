// First-run setup (install Claude, sign in, Mac permissions) and the projects list.
// Plain words only. An unknown answer from setup_state counts as "ready", so the chat is never blocked.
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
  const panel = document.getElementById("setup");
  const list = document.getElementById("project-list");
  const form = document.getElementById("project-add");
  const folder = document.getElementById("project-folder");
  const notice = document.getElementById("project-notice");
  const pick = document.getElementById("pick-folder");
  const title = document.getElementById("project-title");
  const crumb = document.getElementById("crumb-project");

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
    node.textContent = text || "";
    node.hidden = !text;
  }

  function showStep(step) {
    if (!panel) return;
    panel.replaceChildren();
    if (step === "mac_permissions") return showMac();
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

  function showMac() {
    panel.hidden = false;
    panel.append(
      make("h2", "", "הרשאות במחשב"),
      make("p", "", "המחשב יבקש שתאשרו ל-Parti לעבוד עם התוכנות. לכל הרשאה יש כרטיס: לחצו, וסמנו את Parti ברשימה.")
    );
    const error = make("p", "notice");
    error.setAttribute("role", "alert");
    error.hidden = true;
    call("mac_permission_cards").then((cards) => {
      (cards || []).forEach((card) => {
        const box = make("div", "p-card perm-card");
        box.dataset.card = card.id;
        const open = make("button", "p-btn", "פתיחת ההגדרה");
        open.type = "button";
        open.addEventListener("click", () => {
          call("open_setting", { id: card.id }).catch((e) => say(error, String(e)));
        });
        box.append(make("h3", "", card.title), make("div", "perm-picture", card.picture.replace("placeholder:", "תמונה: ")), make("p", "", card.why), open);
        panel.insertBefore(box, error);
      });
    });
    const done = make("button", "p-btn p-btn--primary", "סיימתי");
    done.type = "button";
    done.addEventListener("click", () => {
      call("confirm_mac_permissions").then(refresh).catch((e) => say(error, String(e)));
    });
    panel.append(error, done);
  }

  function refresh() {
    return call("setup_state").then(showStep);
  }

  function renderProjects(projects) {
    if (!list) return;
    list.replaceChildren();
    (projects || []).forEach((project) => {
      const row = make("li", "p-card");
      const open = make("button", "p-btn", "פתיחה");
      open.type = "button";
      open.addEventListener("click", () => {
        call("open_project", { sessionId: project.session_id })
          .then(() => {
            list.querySelectorAll("li").forEach((li) => li.removeAttribute("aria-current"));
            row.setAttribute("aria-current", "true");
            if (title) title.textContent = project.name;
            if (crumb) crumb.textContent = project.name;
          })
          .catch((e) => say(notice, String(e)));
      });
      const remove = make("button", "p-btn p-btn--quiet", "הסרה מהרשימה");
      remove.type = "button";
      remove.title = "התיקייה והקבצים נשארים במקומם";
      remove.addEventListener("click", () => {
        call("remove_project", { sessionId: project.session_id }).then(loadProjects);
      });
      const name = make("span", "project-name", project.name);
      name.dir = "auto";
      row.append(name, open, remove);
      list.append(row);
    });
  }

  function loadProjects() {
    return call("list_projects").then(renderProjects);
  }

  // The system's folder picker, when there is one. Typing or pasting a path always works too.
  function picker() {
    const dialog = window.__TAURI__ && window.__TAURI__.dialog;
    return dialog && dialog.open ? dialog : null;
  }
  if (pick && picker()) {
    pick.hidden = false;
    pick.addEventListener("click", () => {
      // The picker answers with the folder, or nothing when the person cancels.
      Promise.resolve(picker().open({ directory: true, multiple: false }))
        .then((chosen) => {
          if (typeof chosen !== "string" || !chosen) return;
          folder.value = chosen;
          form.requestSubmit();
        })
        .catch((e) => say(notice, String(e)));
    });
  }

  if (form) {
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      const value = folder.value.trim();
      if (!value) return;
      say(notice, "");
      call("add_project", { folder: value })
        .then(() => {
          folder.value = "";
          return loadProjects();
        })
        .catch((e) => say(notice, String(e)));
    });
  }

  refresh();
  loadProjects();
})();
