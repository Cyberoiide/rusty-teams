// The own status in the account menu (views/status_menu.rs): availability, Reset status, and Set
// status message (status_message_dialog.rs).
import { api } from "../../api.js";
import { el, icon } from "../../dom.js";
import { accountMenu, app, live } from "../../registry.js";
import { dialog, menu } from "../../ui.js";
import { refreshPresence, statusGlyph } from "./presence.js";
import { guarded, write } from "./shared.js";

const GLYPH = 16;
const HOUR_MS = 3600000;
const MAX_NOTE = 280;
// ForcedKind codes, what they show as, the label to pick them, and their dot.
const KINDS = [
  ["Available", "Available", "Available", "available"],
  ["Busy", "Busy", "Busy", "busy"],
  ["DoNotDisturb", "Do not disturb", "Do not disturb", "dnd"],
  ["BeRightBack", "Be right back", "Be right back", "away"],
  ["Away", "Away", "Appear away", "away"],
  ["Offline", "Offline", "Appear offline", "offline"],
];

// `GET /api/status/own`, or null before it answered.
let own = null;

async function refreshOwn() {
  try {
    own = await api("GET", "/api/status/own");
  } catch (error) {
    app.failed(error);
  }
}

live.push({ id: "own-status", type: "status", handle: refreshOwn });
live.push({ id: "own-status-resync", type: "resync", handle: refreshOwn });

async function setStatus(label, body) {
  if (!(await write(label, "PUT", "/api/status/own", body))) return;
  refreshOwn();
  refreshPresence();
}

// A menu line with a coloured status dot, which `menu` of ui.js does not draw.
function line(kind, label, run, ...trail) {
  const node = el("button", "menu-item", statusGlyph(kind, GLYPH), el("span", "menu-label", label), ...trail);
  node.type = "button";
  node.addEventListener("click", run);
  return node;
}

function choices(anchor) {
  // Opened from the account menu, which is gone by now: a menu of its own.
  const picked = (code) => own?.forced && own.availability === code;
  menu(anchor, [
    ...KINDS.map(([code, , label, kind]) => ({
      node: (close) => {
        const run = () => {
          close();
          setStatus(label, { availability: code });
        };
        return line(kind, label, run, picked(code) ? icon("check", 16) : null);
      },
    })),
    null,
    { label: "Reset status", icon: "rotate_left", run: () => setStatus("Reset status", { availability: "reset" }) },
  ]);
}

function availabilityLine(close) {
  const node = line("", "", () => {
    const { left, top } = node.getBoundingClientRect();
    close();
    choices({ x: left, y: top });
  }, icon("keyboard_arrow_right", 16));
  function draw() {
    const known = KINDS.find(([code]) => code === own?.availability);
    node.querySelector(".chat-list-glyph").dataset.presence = known?.[3] || "";
    node.querySelector(".menu-label").textContent = known?.[1] || "Unknown";
  }
  draw();
  // It may have changed on another device since.
  refreshOwn().then(draw);
  return node;
}

// The end of today, or of Saturday, as status_choice.rs end_of_day and end_of_week.
function expiry(choice) {
  const now = new Date();
  if (choice === "1") return new Date(now.getTime() + HOUR_MS);
  if (choice === "4") return new Date(now.getTime() + 4 * HOUR_MS);
  const end = new Date(now);
  if (choice === "week") end.setDate(end.getDate() + 6 - end.getDay());
  end.setHours(23, 59, 59, 999);
  return end;
}

function noteDialog() {
  const text = el("textarea", "chat-list-input chat-list-note-input");
  text.placeholder = "What's your status message?";
  text.setAttribute("aria-label", "Status message");
  text.maxLength = MAX_NOTE;
  text.value = own?.note?.text || "";
  const after = el("select", "chat-list-input");
  for (const [value, label] of [["never", "Never"], ["1", "1 hour"], ["4", "4 hours"], ["today", "Today"], ["week", "This week"]]) {
    const option = el("option", null, label);
    option.value = value;
    after.append(option);
  }
  after.value = "today";
  const shown = el("input");
  shown.type = "checkbox";
  shown.checked = Boolean(own?.note?.show_when_messaged);
  const save = (note) => api("PUT", "/api/status/own", { note }).then(refreshOwn);
  dialog({
    title: "Set status message",
    body: el("div", "chat-list-form", text, el("label", "chat-list-label", el("span", null, "Clear status message after"), after), el("label", "chat-list-choice", shown, el("span", null, "Show when people message me"))),
    actions: [
      { label: "Clear message", disabled: !own?.note, run: () => save(null) },
      {
        label: "Done",
        primary: true,
        run() {
          const typed = text.value.trim();
          if (!typed) return save(null);
          const note = { text: typed, show_when_messaged: shown.checked };
          return save(after.value === "never" ? note : { ...note, expires_at: expiry(after.value).toISOString() });
        },
      },
    ],
  });
  text.focus();
}

accountMenu.push(
  { id: "chat-list-status", order: 10, node: guarded(availabilityLine, "") },
  { id: "chat-list-note", order: 11, label: "Set status message", icon: "edit", run: guarded(noteDialog) },
);
