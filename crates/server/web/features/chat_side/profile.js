// A person's card (views/profile_card.rs): photo, name, job, status, contact, the manager and the
// number of direct reports. Beside the tap on a desktop, a sheet at the bottom of a phone (ui.js).
import { api } from "../../api.js";
import { face } from "../../avatar.js";
import { el, icon } from "../../dom.js";
import { popup, toast } from "../../ui.js";
import { statusGlyph } from "../chat_list/presence.js";
import { PHONE, enc, guarded, loadInto, textButton } from "./shared.js";

const PHOTO = 64;
const MANAGER_FACE = 24;
const EDGE = 8;
const AVAILABILITY = {
  available: "Available",
  busy: "Busy",
  dnd: "Do not disturb",
  away: "Away",
  offline: "Offline",
};

function localTime(zone) {
  if (!zone) return null;
  try {
    return new Intl.DateTimeFormat([], { timeZone: zone, hour: "2-digit", minute: "2-digit", hourCycle: "h23" }).format(new Date());
  } catch {
    return null;
  }
}

const line = (glyph, ...children) => el("div", "chat-side-profile-line", icon(glyph, 16), ...children);

function contact(profile) {
  const rows = [];
  if (profile.email) {
    const mail = el("a", "chat-side-profile-link", profile.email);
    mail.href = `mailto:${profile.email}`;
    const copy = textButton("chat-side-profile-copy", "Copy email", async () => {
      try {
        await navigator.clipboard.writeText(profile.email);
        toast("Copied");
      } catch {
        toast("Could not copy the email.");
      }
    });
    rows.push(line("mail", mail, copy));
  }
  for (const number of [...(profile.phones || []), profile.mobile].filter(Boolean)) {
    const tel = el("a", "chat-side-profile-link", number);
    tel.href = `tel:${String(number).replace(/[^\d+]/g, "")}`;
    rows.push(line("call", tel));
  }
  const time = localTime(profile.time_zone);
  if (time) rows.push(line("schedule", el("span", null, `${time} local time`)));
  return rows.length > 0 ? el("section", "chat-side-profile-section", el("h3", "chat-side-section-title", "Contact"), ...rows) : null;
}

function organization(profile, reopen) {
  const manager = profile.manager && profile.manager.name ? profile.manager : null;
  const reports = Number(profile.reports) || 0;
  if (!manager && reports <= 0) return null;
  let managerRow = null;
  if (manager) {
    const lines = el(
      "span",
      "chat-side-profile-manager-lines",
      el("span", "chat-side-person-name", manager.name),
      manager.title ? el("span", "chat-side-profile-muted", manager.title) : null,
    );
    managerRow = el("button", "chat-side-person", face(manager.id || null, manager.name, MANAGER_FACE), lines);
    managerRow.type = "button";
    if (manager.id) managerRow.addEventListener("click", guarded(() => reopen(manager)));
    else managerRow.disabled = true;
  }
  const count = reports === 1 ? "1 direct report" : reports > 1 ? `${reports} direct reports` : null;
  return el(
    "section",
    "chat-side-profile-section",
    el("h3", "chat-side-section-title", "Organization"),
    manager ? el("div", "chat-side-profile-muted", "Manager") : null,
    managerRow,
    count ? el("div", "chat-side-profile-muted", count) : null,
  );
}

function card(person, profile, reopen) {
  const name = profile.name || person.name || "Unknown person";
  const where = [profile.department, profile.company].filter(Boolean).join(" · ");
  const status = AVAILABILITY[profile.availability];
  // `out_of_office`: null when not, "" when away without a note, else the note.
  const away = typeof profile.out_of_office === "string";
  return [
    el(
      "div",
      "chat-side-profile-head",
      face(profile.id || person.id, name, PHOTO),
      el(
        "div",
        "chat-side-profile-lines",
        el("div", "chat-side-profile-name", name),
        profile.title ? el("div", "chat-side-profile-muted", profile.title) : null,
        where ? el("div", "chat-side-profile-muted", where) : null,
        profile.office ? el("div", "chat-side-profile-muted", profile.office) : null,
        status
          ? el("div", "chat-side-profile-status", statusGlyph(profile.availability, 10), el("span", null, status))
          : null,
        profile.status_note ? el("div", "chat-side-profile-note", profile.status_note) : null,
      ),
    ),
    away ? el("div", "chat-side-profile-away", profile.out_of_office || "Out of office") : null,
    contact(profile),
    organization(profile, reopen),
  ];
}

// `person`: `{ id, name }`. `anchor`: an element or `{ x, y }`.
export function openProfile(anchor, person) {
  const node = el("div", "chat-side-profile");
  node.setAttribute("aria-label", person.name || "Unknown person");
  // The card itself takes the focus the popup gives, not its first link.
  node.tabIndex = -1;
  let alive = true;
  let point = anchor;
  if (anchor instanceof Element) {
    const box = anchor.getBoundingClientRect();
    point = { x: box.left, y: box.bottom };
  }
  const close = popup(anchor, node, () => (alive = false));
  const reopen = (other) => {
    close();
    openProfile(point, other);
  };
  loadInto(node, {
    loading: "Loading ...",
    load: () => api("GET", `/api/people/${enc(person.id)}/profile`),
    draw(profile) {
      requestAnimationFrame(() => fit(node));
      return card(person, profile || {}, reopen);
    },
    failed: "Profile details could not be loaded.",
    alive: () => alive,
  });
}

// The card was placed by its size while loading: the answer may make it reach below the window.
function fit(node) {
  const dialog = node.closest("dialog");
  if (!dialog || PHONE.matches) return;
  const box = dialog.getBoundingClientRect();
  if (box.bottom > innerHeight - EDGE) dialog.style.top = `${Math.max(EDGE, innerHeight - box.height - EDGE)}px`;
}
