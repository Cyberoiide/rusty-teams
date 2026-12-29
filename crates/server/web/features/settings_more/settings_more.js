// Settings of this feature: theme and regional format (kept in this browser), the chat settings the
// Teams account keeps, the organizations of the account and what agents may do. Shortcuts are in
// shortcuts.js. See ../../README.md for what a feature can add to the page.
import { api } from "../../api.js";
import { el } from "../../dom.js";
import { accountMenu, app, guard, settings } from "../../registry.js";
import * as chatSettings from "./chat_settings.js";
import * as regional from "./regional.js";
import { openShortcuts } from "./shortcuts.js";

const THEME_KEY = "settings_more.theme";
const THEMES = [
  ["system", "Follow operating system theme"],
  ["light", "Light"],
  ["dark", "Dark"],
];
// 14:30, to show each clock choice: settings/regional.rs `clock_label`.
const AFTERNOON = new Date(2026, 0, 1, 14, 30);

// A stored value that is not dark or light follows the system (theme.css without `data-theme`).
function readTheme() {
  try {
    const saved = localStorage.getItem(THEME_KEY);
    return saved === "dark" || saved === "light" ? saved : "system";
  } catch {
    return "system";
  }
}

function applyTheme(theme) {
  if (theme === "system") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = theme;
}

function saveTheme(theme) {
  try {
    if (theme === "system") localStorage.removeItem(THEME_KEY);
    else localStorage.setItem(THEME_KEY, theme);
  } catch {
    // Private mode: the choice lasts until the page closes.
  }
  applyTheme(theme);
}

applyTheme(readTheme());
regional.load();

// One setting: its name and what it does on the left, the control on the right.
function row(label, detail, control) {
  const text = el("span", "settings-more-label", label, detail ? el("span", "settings-more-hint", detail) : null);
  return el("label", "settings-more-row", text, control);
}

// A `<select>` of `[value, label]`; `onChange` runs only on the user's own change.
function select(choices, value, onChange) {
  const node = el("select", "settings-more-select");
  for (const [choice, label] of choices) {
    const option = el("option", null, label);
    option.value = String(choice);
    node.append(option);
  }
  node.value = String(value);
  node.addEventListener("change", () => onChange(node.value));
  return node;
}

function toggle(checked, onChange) {
  const node = el("input", "settings-more-switch");
  node.type = "checkbox";
  node.setAttribute("role", "switch");
  node.checked = checked;
  node.addEventListener("change", () => onChange(node.checked));
  return node;
}

const hint = (text) => el("p", "settings-more-note", text);

// A section whose `build` throws shows a line instead of breaking the settings page.
const section = (id, order, title, build) =>
  settings.push({ id, order, title, create: () => guard(build, null) || hint(`${title} cannot be shown.`) });

function appearance() {
  const theme = select(THEMES, readTheme(), (value) => guard(() => saveTheme(value)));
  const box = el("div", "settings-more-rows");
  const draw = () => {
    const prefs = regional.current();
    const choose = (change) =>
      guard(() => {
        regional.save({ ...prefs, ...change });
        app.redraw();
        draw();
      });
    const clockOf = (clock) => regional.resolve({ ...prefs, clock }).clock(AFTERNOON);
    const clocks = [
      ["auto", `Automatic (${clockOf("auto")})`],
      ["24", `24-hour (${clockOf("24")})`],
      ["12", `12-hour (${clockOf("12")})`],
    ];
    const autoDay = regional.weekday(regional.resolve({ ...prefs, firstDay: null }).firstDay);
    const days = [["", `Automatic (${autoDay})`], ...regional.FIRST_DAYS.map((day) => [day, regional.weekday(day)])];
    const regions = [
      ["", "Automatic"],
      ...[...regional.REGIONS].sort((a, b) => a.name.localeCompare(b.name)).map(({ code, name }) => [code, name]),
    ];
    box.replaceChildren(
      row("Theme", null, theme),
      row(
        "Region",
        "Date format, also when the app language differs",
        select(regions, prefs.region ?? "", (value) => choose({ region: value || null })),
      ),
      row(
        "Time format",
        "Times in chats, calendar and notifications",
        select(clocks, prefs.clock, (value) => choose({ clock: value })),
      ),
      row(
        "First day of week",
        "Calendar weeks, months and date pickers start on this day",
        select(days, prefs.firstDay ?? "", (value) => choose({ firstDay: value === "" ? null : Number(value) })),
      ),
    );
  };
  draw();
  return el("div", "settings-more-section", box, hint("Kept in this browser only."));
}

// The address that Microsoft's sign-in page opens with, saved once the box is left.
function signIn() {
  const box = el("input", "settings-more-select");
  box.type = "email";
  box.autocomplete = "email";
  box.placeholder = "you@company.com";
  box.disabled = true;
  const problem = el("p", "settings-more-problem");
  problem.setAttribute("role", "alert");
  api("GET", "/api/signin/email").then(
    ({ email }) => {
      box.value = email;
      box.disabled = false;
    },
    (error) => {
      app.failed(error);
      problem.textContent = "The address could not be read.";
    },
  );
  box.addEventListener("change", () =>
    guard(async () => {
      problem.textContent = "";
      try {
        box.value = (await api("PUT", "/api/signin/email", { email: box.value })).email;
      } catch (error) {
        app.failed(error);
        problem.textContent = error.code === "email" ? "Not saved: that is not an email address." : "Not saved. Try again.";
      }
    }),
  );
  return el(
    "div",
    "settings-more-section",
    el("div", "settings-more-rows", row("Email address", "Microsoft's sign-in page opens with it filled in", box)),
    problem,
    hint("Kept on this server and sent to Microsoft when you sign in."),
  );
}

const DENSITY = [
  ["comfy", "Comfy"],
  ["compact", "Compact"],
];
const ENTER_KEY = [
  ["send", "Send the message"],
  ["new_line", "Start a new line (to send, select Send or use Ctrl+Enter)."],
];

function notSaved(error) {
  if (error.code === "teams not signed in") return "Not saved: Teams is not signed in.";
  return "Not saved: Teams did not take the change. Try again.";
}

// Read from the account when the page opens; written only on a change the user makes, one at a time.
function chats() {
  const box = el("div", "settings-more-rows", hint("Loading…"));
  const problem = el("p", "settings-more-problem");
  problem.setAttribute("role", "alert");
  let saving = false;

  // Not while a change is saved: its controls stay disabled until it settles and draws again.
  const draw = () => {
    const shown = chatSettings.current();
    if (saving) return;
    if (!shown) return box.replaceChildren(hint("The chat settings could not be read."));
    const change = (body) =>
      guard(async () => {
        if (saving) return;
        saving = true;
        problem.textContent = "";
        controls.forEach((control) => (control.disabled = true));
        try {
          await chatSettings.save(body);
        } catch (error) {
          app.failed(error);
          problem.textContent = notSaved(error);
        }
        saving = false;
        // Back to what the account has: the new value, or the old one after a failure.
        draw();
      });
    const controls = [
      select(DENSITY, shown.message_density, (value) => change({ message_density: value })),
      select(ENTER_KEY, shown.enter_key, (value) => change({ enter_key: value })),
      toggle(shown.read_receipts, (value) => change({ read_receipts: value })),
    ];
    box.replaceChildren(
      shown.stale ? hint("Teams could not be reached: last known settings.") : "",
      row("Message density", "Compact your chats and see more messages", controls[0]),
      row("When writing a message, press Enter to", "This setting doesn't apply when message formatting is active.", controls[1]),
      row(
        "Read receipts",
        "Let people know when you've seen their messages and know when they've seen yours.",
        controls[2],
      ),
    );
  };

  // What the chat box read already shows at once. The newest of this read, an earlier one and any
  // save wins: chat_settings.js keeps them apart.
  if (chatSettings.current()) guard(draw);
  chatSettings.read().then(
    () => guard(draw),
    (error) => {
      app.failed(error);
      guard(draw);
    },
  );
  return el("div", "settings-more-section", hint("Read from your Teams account"), box, problem);
}

function orgs() {
  const box = el("div", "settings-more-rows", hint("Loading…"));
  api("GET", "/api/orgs").then(
    ({ orgs: list }) =>
      guard(() =>
        box.replaceChildren(
          ...list.map((org) => {
            const name = org.guest ? `${org.name} (Guest)` : org.name;
            let open = null;
            if (typeof org.link === "string" && org.link.startsWith("https://")) {
              open = el("a", "settings-more-link", "Open in Teams");
              open.href = org.link;
              open.target = "_blank";
              open.rel = "noopener noreferrer";
            }
            return el("div", "settings-more-row", el("span", "settings-more-label", name), open);
          }),
        ),
      ),
    (error) => {
      app.failed(error);
      const why = error.code === "teams not signed in" ? "Teams is not signed in." : "The organizations could not be read.";
      box.replaceChildren(hint(why));
    },
  );
  return el(
    "div",
    "settings-more-section",
    box,
    hint("This app stays signed in to one organization. Switch to another one in Teams."),
  );
}

function agents() {
  const box = el("div", "settings-more-rows", hint("Loading…"));
  const onOff = (on) => (on ? "On" : "Off");
  api("GET", "/api/agent-status").then(
    (status) =>
      guard(() => {
        if (status.mcp === null) return box.replaceChildren(hint("Not known."));
        const line = (label, value) =>
          el("div", "settings-more-row", el("span", "settings-more-label", label), el("span", "settings-more-value", value));
        box.replaceChildren(
          line("MCP server", status.mcp ? `On, at ${status.path} on this server` : "Off"),
          line("Chats", status.chats ? "All chats" : "None"),
          line("Channels", status.channels ? "All channels" : "None"),
          line("Write messages and reactions", status.write ? "On" : "Off: read only"),
          line("Calendar and meetings", onOff(status.calendar)),
          line("Meeting transcripts", onOff(status.transcripts)),
        );
      }),
    (error) => {
      app.failed(error);
      box.replaceChildren(hint("The agent settings could not be read."));
    },
  );
  return el("div", "settings-more-section", box, hint("Agents connect with the MCP token, which is never shown here."));
}

section("appearance", 10, "Appearance", appearance);
section("sign-in", 15, "Sign-in", signIn);
section("chats", 20, "Chats", chats);
section("organizations", 200, "Organizations", orgs);
section("agents", 210, "Agents", agents);

// Not on a touch screen, which has no keys to press.
accountMenu.push({
  id: "shortcuts",
  order: 200,
  label: "Keyboard shortcuts",
  icon: "help",
  visible: () => !matchMedia("(pointer: coarse)").matches,
  run: () => guard(openShortcuts),
});
