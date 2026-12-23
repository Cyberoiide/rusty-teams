// New meeting (crates/app/src/views/new_meeting_dialog.rs) and its people field. Invitations reach
// others: one request at a time in the whole page, one tap for each, and a try without a clear
// answer is told, also after the page was loaded again, and never repeated by itself.
import { api, sendId } from "../../api.js";
import { face } from "../../avatar.js";
import { el, icon } from "../../dom.js";
import { app } from "../../registry.js";
import { dialog, toast } from "../../ui.js";
import { ARM_MS, neverSent } from "./event.js";
import { addDays, dayKey, isoLocal, momentOf, readDay } from "./layout.js";

const KEPT_KEY = "rt.calendar.unsure";
const FIELDS = ["title", "start", "end", "attendees", "note"];
const MAX_TITLE = 255;
const MAX_NOTE = 20000;
const MAX_ADDRESS = 254;
const MAX_QUERY = 100;
const SEARCH_DEBOUNCE_MS = 250;
// The directory did not answer in time: it is asked once more.
const PARTIAL_AGAIN_MS = 1000;
const AVATAR_SIZE = 32;
const LENGTH_MINUTES = 30;
// The calendar service shows a new event a little later.
const LOAD_AGAIN_MS = 5000;
// is_address in crates/server/src/web/features/calendar.rs.
const ADDRESS = /^[^\s,;"<>@\p{Cc}]+@[^\s,;"<>@.\p{Cc}]+(\.[^\s,;"<>@.\p{Cc}]+)+$/u;
const TOUCH = window.matchMedia("(pointer: coarse)");

const isAddress = (text) => typeof text === "string" && text.length <= MAX_ADDRESS && ADDRESS.test(text);
const sameMail = (a, b) => a.toLowerCase() === b.toLowerCase();

// Tries without a clear answer, and ones that were not sent after their dialog had gone:
// `{ id, form, notSent }`. A try is in it from before its request leaves, so a page the phone
// throws away meanwhile still knows about it.
let memory = null;

function notices() {
  if (memory) return memory;
  try {
    const kept = JSON.parse(localStorage.getItem(KEPT_KEY) || "[]");
    return Array.isArray(kept) ? kept : [];
  } catch {
    return [];
  }
}

function keep(list) {
  try {
    if (list.length > 0) localStorage.setItem(KEPT_KEY, JSON.stringify(list));
    else localStorage.removeItem(KEPT_KEY);
    memory = null;
  } catch {
    // Private mode: the notices live as long as the page.
    memory = list;
  }
}

const dropNotice = (id) => keep(notices().filter((notice) => notice.id !== id));
const putNotice = (notice) => keep([...notices().filter(({ id }) => id !== notice.id), notice]);

function noticeText({ form, notSent }) {
  return notSent
    ? `“${form.title}” was not created.`
    : `“${form.title}” may have been created. Check the calendar before you create it again.`;
}

// The request that runs now: `{ id, title }`.
let sending = null;

// The lines over the calendar.
export function noticeLines(page) {
  return notices()
    .filter((notice) => notice.id !== sending?.id)
    .map((notice) => {
      const action = (label, run) => {
        const button = el("button", "notice-action calendar-notice-action", label);
        button.type = "button";
        button.addEventListener("click", run);
        return button;
      };
      const node = el(
        "div",
        "calendar-notice",
        el("span", "calendar-notice-text", noticeText(notice)),
        action("Put the details back", () => openCreate(page, { from: notice })),
        action("Dismiss", () => {
          dropNotice(notice.id);
          page.redraw();
        }),
      );
      node.dataset.id = notice.id;
      node.setAttribute("role", "status");
      return node;
    });
}

// The people to invite: chips, the box, and what the search found for the text in it.
function peopleField(changed) {
  let people = [];
  let found = { text: "", people: [], said: "" };
  let rows = [];
  let active = -1;
  // The debounce, or the second search after a partial answer.
  let timer = null;
  // The text already searched once more after a partial answer.
  let again = null;
  let stopped = false;

  const chips = el("div", "calendar-chips");
  const input = el("input", "picker-input calendar-input");
  input.type = "text";
  input.inputMode = "email";
  input.autocomplete = "off";
  input.spellcheck = false;
  input.setAttribute("autocapitalize", "off");
  input.placeholder = "Enter name or email";
  input.setAttribute("aria-label", "People");
  input.setAttribute("role", "combobox");
  input.setAttribute("aria-controls", "calendar-people-list");
  const list = el("div", "calendar-people-list");
  list.id = "calendar-people-list";
  list.setAttribute("role", "listbox");
  list.setAttribute("aria-label", "People");
  const element = el("div", "calendar-people", chips, input, list);
  const typed = () => input.value.trim();

  function add(person) {
    if (!people.some(({ mail }) => sameMail(mail, person.mail))) people.push({ name: person.name || person.mail, mail: person.mail });
  }

  function drawChips() {
    chips.hidden = people.length === 0;
    chips.replaceChildren(
      ...people.map((person) => {
        const cross = el("button", "calendar-chip-remove", icon("close", 14));
        cross.type = "button";
        cross.setAttribute("aria-label", `Remove ${person.name} ${person.name === person.mail ? "" : person.mail}`.trim());
        cross.addEventListener("click", () => {
          people = people.filter((one) => one !== person);
          drawChips();
          input.focus();
        });
        const mail = person.name === person.mail ? null : el("span", "calendar-chip-mail", person.mail);
        return el("span", "calendar-chip", el("span", "calendar-chip-text", el("span", "calendar-chip-name", person.name), mail), cross);
      }),
    );
    changed();
  }

  function pick(person) {
    add(person);
    input.value = "";
    search();
    drawChips();
    input.focus();
  }

  // Only what belongs to the text in the box can be picked.
  function drawRows() {
    const text = typed();
    const known = found.text === text ? found.people : [];
    const own = isAddress(text) && !known.some(({ mail }) => isAddress(mail) && sameMail(mail, text));
    rows = [...(own ? [{ id: null, name: text, mail: text }] : []), ...known].map((person) => {
      const usable = isAddress(person.mail);
      const more = usable ? [person.name === person.mail ? null : person.mail, person.title] : ["No email address found"];
      const node = el(
        "button",
        "picker-row calendar-people-row",
        face(person.id, person.name, AVATAR_SIZE),
        el(
          "span",
          "calendar-person-text",
          el("span", "calendar-person-name", person.name || person.mail),
          el("span", "calendar-person-more", more.filter(Boolean).join(" · ")),
        ),
      );
      node.type = "button";
      node.tabIndex = -1;
      node.disabled = !usable;
      node.setAttribute("role", "option");
      // The box keeps focus, and with it a phone its keyboard.
      node.addEventListener("mousedown", (event) => event.preventDefault());
      node.addEventListener("click", () => pick(person));
      return { person, node, usable };
    });
    rows.forEach(({ node }, index) => (node.id = `calendar-people-${index}`));
    active = -1;
    const said = found.text === text && text ? found.said : "";
    list.replaceChildren(...rows.map(({ node }) => node), said ? el("p", "calendar-quiet", said) : "");
    list.hidden = rows.length === 0 && !said;
    input.setAttribute("aria-expanded", String(rows.length > 0));
    markActive();
  }

  function markActive() {
    rows.forEach(({ node }, index) => {
      node.classList.toggle("active", index === active);
      node.setAttribute("aria-selected", String(index === active));
    });
    if (active < 0) input.removeAttribute("aria-activedescendant");
    else {
      input.setAttribute("aria-activedescendant", rows[active].node.id);
      rows[active].node.scrollIntoView({ block: "nearest" });
    }
  }

  function search() {
    clearTimeout(timer);
    drawRows();
    const text = typed();
    if (!text || text.length > MAX_QUERY || (found.text === text && !found.partial)) return;
    timer = setTimeout(async () => {
      let answer;
      try {
        const { people, partial } = await api("GET", `/api/people?q=${encodeURIComponent(text)}`);
        const more = Boolean(partial) && again !== text;
        const said = more ? "Still searching the directory…" : people.length === 0 ? "No results" : "";
        answer = { text, people, said, partial: more };
      } catch (error) {
        app.failed(error);
        const said = error.status === 404 ? "Search is not available." : "Search failed.";
        answer = { text, people: [], said: `${said} Type an email address.` };
      }
      if (stopped || text !== typed()) return;
      found = answer;
      drawRows();
      if (!answer.partial) return;
      again = text;
      timer = setTimeout(() => text === typed() && search(), PARTIAL_AGAIN_MS);
    }, SEARCH_DEBOUNCE_MS);
  }

  // Whole addresses before a comma or semicolon become chips, pasted ones too. Not by the key: a
  // phone's keyboard does not name it.
  function takeAddresses() {
    const parts = input.value.split(/[,;]/);
    const last = parts.pop();
    if (!parts.some((part) => isAddress(part.trim()))) return;
    const rest = [];
    for (const part of parts) {
      if (isAddress(part.trim())) add({ mail: part.trim() });
      else if (part.trim()) rest.push(part.trim());
    }
    if (last.trim()) rest.push(last.trim());
    input.value = rest.join(", ");
    drawChips();
  }

  input.addEventListener("input", () => {
    takeAddresses();
    search();
  });
  input.addEventListener("keydown", (event) => {
    if (event.isComposing) return;
    if (event.key === "Enter") {
      event.preventDefault();
      const text = typed();
      const chosen = rows[active] || rows.find(({ person, usable }) => usable && sameMail(person.mail, text));
      if (chosen) pick(chosen.person);
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      const usable = rows.flatMap((row, index) => (row.usable ? [index] : []));
      if (usable.length === 0) return;
      event.preventDefault();
      const step = event.key === "ArrowDown" ? 1 : -1;
      const at = active < 0 && step < 0 ? 0 : usable.indexOf(active);
      active = usable[(at + step + usable.length) % usable.length];
      markActive();
    } else if (event.key === "Backspace" && input.value === "" && !event.repeat && people.length > 0) {
      people.pop();
      drawChips();
    }
  });

  drawRows();
  return {
    element,
    input,
    people: () => people.map(({ name, mail }) => ({ name, mail })),
    leftover: typed,
    // The dialog closed: no search after this.
    stop() {
      stopped = true;
      clearTimeout(timer);
    },
    set(list) {
      people = [];
      for (const person of list) if (isAddress(person.mail)) add(person);
      drawChips();
    },
  };
}

function labeled(text, field) {
  return el("label", "calendar-field", el("span", "calendar-label", text), field);
}

function inputOf(type, label) {
  const node = el("input", "picker-input calendar-input");
  node.type = type;
  if (label) node.setAttribute("aria-label", label);
  return node;
}

function checkbox(text) {
  const input = el("input");
  input.type = "checkbox";
  return { input, node: el("label", "calendar-check", input, el("span", null, text)) };
}

// The wall clock as a number, for moving the end along: the clock change plays no part in it.
const wall = (day, time) => Date.parse(`${day}T${time}Z`);
const LENGTH_MS = LENGTH_MINUTES * 60000;

function nextHalfHour() {
  const now = new Date();
  const at = new Date(now.getFullYear(), now.getMonth(), now.getDate(), now.getHours(), now.getMinutes() < 30 ? 30 : 60);
  return { day: dayKey(at), time: isoLocal(at).slice(11, 16) };
}

function emptyForm({ day, time }) {
  const end = new Date(wall(day, time) + LENGTH_MS).toISOString();
  return {
    title: "", people: [], allDay: false, teams: true, note: "",
    startDay: day, startTime: time, endDay: end.slice(0, 10), endTime: end.slice(11, 16),
  };
}

// What `POST /api/calendar` takes, but for the id, or `{ problem }`.
function payloadOf(form, leftover) {
  const problem = (text) => ({ problem: text });
  if (!form.title) return problem("Add a title.");
  const [first, last] = [readDay(form.startDay), readDay(form.endDay)];
  if (!first || !last) return problem("Pick a date.");
  let [start, end] = [first, addDays(last, 1)];
  if (!form.allDay) {
    start = momentOf(form.startDay, form.startTime);
    end = momentOf(form.endDay, form.endTime);
    if (!start) return problem("That start time does not exist.");
    if (!end) return problem("That end time does not exist.");
  }
  if (end <= start) return problem("The end must be after the start.");
  if (leftover) return problem(`Add or remove “${leftover}” first.`);
  const written = form.allDay ? dayKey : isoLocal;
  return {
    payload: {
      title: form.title, all_day: form.allDay, start: written(start), end: written(end),
      attendees: form.people, teams: form.teams, note: form.note,
    },
  };
}

// `slot` is `{ day, time }` on the page's clock, `from` a notice whose details come back. `page` is
// the calendar: `reload()`, `redraw()` and `shown()`.
export function openCreate(page, { slot, from } = {}) {
  if (sending) return toast(`“${sending.title}” is still being created.`);
  const openedAt = performance.now();
  const initial = from ? from.form : emptyForm(slot || nextHalfHour());

  const title = inputOf("text");
  title.placeholder = "Add a title";
  title.maxLength = MAX_TITLE;
  const people = peopleField(() => label());
  const allDay = checkbox("All day");
  const startDay = inputOf("date", "Start date");
  const startTime = inputOf("time", "Start time");
  const endDay = inputOf("date", "End date");
  const endTime = inputOf("time", "End time");
  const teams = checkbox("Teams meeting");
  const note = el("textarea", "picker-input calendar-input calendar-note");
  note.placeholder = "Add details";
  note.maxLength = MAX_NOTE;
  note.rows = 4;

  const when = (text, day, time) => el("div", "calendar-field", el("span", "calendar-label", text), el("div", "calendar-when", day, time));
  const warning = from ? el("p", "calendar-form-warning", noticeText(from)) : null;
  // Disabled as one while the request runs, with its chips and what the search finds.
  const fields = el(
    "fieldset",
    "calendar-form",
    warning,
    labeled("Title", title),
    el("div", "calendar-field", el("span", "calendar-label", "People"), people.element),
    allDay.node,
    el("div", "calendar-times", when("Start", startDay, startTime), when("End", endDay, endTime)),
    teams.node,
    labeled("Details", note),
  );

  function drawTimes() {
    startTime.hidden = allDay.input.checked;
    endTime.hidden = allDay.input.checked;
  }
  const readForm = () => ({
    title: title.value.trim(),
    people: people.people(),
    allDay: allDay.input.checked,
    startDay: startDay.value,
    startTime: startTime.value,
    endDay: endDay.value,
    endTime: endTime.value,
    teams: teams.input.checked,
    note: note.value,
  });

  title.value = initial.title;
  allDay.input.checked = initial.allDay;
  startDay.value = initial.startDay;
  startTime.value = initial.startTime;
  endDay.value = initial.endDay;
  endTime.value = initial.endTime;
  teams.input.checked = initial.teams;
  note.value = initial.note;
  drawTimes();
  allDay.input.addEventListener("change", drawTimes);

  let startedAt = wall(startDay.value, startTime.value);
  const moveEnd = () => {
    const start = wall(startDay.value, startTime.value);
    // Half typed.
    if (Number.isNaN(start)) return;
    const end = new Date(wall(endDay.value, endTime.value) + start - startedAt);
    startedAt = start;
    if (Number.isNaN(end.getTime())) return;
    endDay.value = end.toISOString().slice(0, 10);
    endTime.value = end.toISOString().slice(11, 16);
  };
  startDay.addEventListener("input", moveEnd);
  startTime.addEventListener("input", moveEnd);

  async function send() {
    if (performance.now() - openedAt < ARM_MS || sending) return false;
    const form = readForm();
    const { problem, payload } = payloadOf(form, people.leftover());
    if (problem) return say(problem);
    // A new id on every tap: the server keeps the answer of an id, a "not sent" too. An unclear
    // answer closes the form, and its details come back only under a new id.
    const id = sendId();
    sending = { id, title: payload.title };
    putNotice({ id, form });
    fields.disabled = true;
    label();
    let error = null;
    try {
      await api("POST", "/api/calendar", { id, ...payload });
    } catch (thrown) {
      error = thrown;
      app.failed(error);
    }
    sending = null;
    fields.disabled = false;
    label();
    const notSent = error !== null && neverSent(error, FIELDS);
    // Not when it was closed meanwhile, or by `app.failed` with the session.
    const stays = notSent && fields.closest("dialog")?.open === true;
    // To get through a new login the page loads again, and the form goes with it.
    if (notSent && (!stays || error.name === "LoginExpired")) putNotice({ id, form, notSent });
    else if (!error || notSent) dropNotice(id);
    // The new try takes the place of the one its details came from.
    if (from && !notSent) dropNotice(from.id);
    page.redraw();
    if (stays) return say(error.code === "teams not signed in" ? "Not sent: Teams is not signed in." : "Not sent. Try again.");
    if (!error) {
      toast("Meeting created");
      setTimeout(page.reload, LOAD_AGAIN_MS);
    } else if (!page.shown()) {
      toast(noticeText({ form, notSent }));
    }
    page.reload();
    return true;
  }

  const { buttons } = dialog({ title: "New meeting", body: fields, actions: [{ label: "Save", primary: true, run: send }], onClose: people.stop });
  const problemLine = fields.closest(".dialog-content").querySelector(".dialog-problem");

  function say(text) {
    problemLine.textContent = text;
    return false;
  }

  function label() {
    const count = people.people().length;
    const invite = count === 0 ? "Save" : `Send invite to ${count} ${count === 1 ? "person" : "people"}`;
    buttons[0].textContent = sending ? "Sending…" : invite;
  }

  people.set(initial.people);
  // On a touch screen the keyboard would cover half of the form.
  if (!TOUCH.matches) title.focus();
}
