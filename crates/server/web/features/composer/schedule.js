// Scheduled send (desktop composer/schedule.rs, app-base schedule_time.rs, scheduled_toolbar.rs): a
// right click or a long press on send, the "+" menu or /schedulemessage open a dialog with the
// desktop's presets and a day and time. The server gets the local time with its offset. A line
// over the box counts the chat's scheduled messages and lists them, to edit or delete.
import { api, sendId } from "../../api.js";
import { SAID, neverLeft } from "../../composer.js";
import { el, icon } from "../../dom.js";
import { app, composerParts, strips } from "../../registry.js";
import { confirm, dialog, onLongPress, toast } from "../../ui.js";
import { chipsOf } from "./attachments.js";
import { mentionsIn } from "./mentions.js";
import { chatPath, fill, inChat, replaceAll, textButton } from "./shared.js";

const LATER_TODAY_HOURS = 3;
const LATER_TODAY_CUTOFF_HOUR = 20;
const MORNING_HOUR = 8;
const SLOT_MINUTES = 30;
const TIME_STEP_MINUTES = 15;
// Teams schedules up to a week ahead.
const MAX_DAYS_AHEAD = 7;
const DAY_MS = 86400000;
// A scheduled message that went out leaves the list a little after its time.
const DUE_SLACK_MS = 5000;
// A list that could not be read is read again after this long.
const RETRY_MS = 30000;
const MAX_TIMER_MS = 2 ** 31 - 1;

const TITLE = "Schedule message";
const CONFIRM = "Schedule";
const BLOCKED = {
  blank: "Nothing to schedule yet",
  editing: "Can't schedule while editing",
  files: "Can't schedule messages with images or files yet",
  mentions: "Can't schedule messages with mentions yet",
  replies: "Can't schedule replies yet",
};
const UNREAD = "Scheduled messages could not be loaded";
const MAYBE = "This may already be scheduled. Check the list before trying again.";
const PAST = "That time has passed.";
const TOO_FAR = "Teams schedules up to 7 days ahead.";
const BAD_TIME = "Enter a time like 14:30.";
const ROW_TIME = "Scheduled %{when}";
const EDITING = "Editing scheduled message - %{time}";

const two = (n) => String(n).padStart(2, "0");

// RFC 3339 in the device's own zone, with its offset: "2026-12-24T09:00:00+01:00".
export function localRfc3339(date) {
  const offset = -date.getTimezoneOffset();
  const sign = offset < 0 ? "-" : "+";
  const zone = `${sign}${two(Math.floor(Math.abs(offset) / 60))}:${two(Math.abs(offset) % 60)}`;
  const day = `${date.getFullYear()}-${two(date.getMonth() + 1)}-${two(date.getDate())}`;
  return `${day}T${two(date.getHours())}:${two(date.getMinutes())}:${two(date.getSeconds())}${zone}`;
}

const clock = (date) => date.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
const weekdayClock = (date) => `${date.toLocaleDateString(undefined, { weekday: "short" })} ${clock(date)}`;
// "Thursday 24 December, 09:00", in the device's language.
export const inWords = (date) =>
  date.toLocaleString(undefined, { weekday: "long", day: "numeric", month: "long", hour: "2-digit", minute: "2-digit" });

const morning = (day) => new Date(day.getFullYear(), day.getMonth(), day.getDate(), MORNING_HOUR);
const valid = (at, now) => at > now && at - now <= MAX_DAYS_AHEAD * DAY_MS;

// The desktop's presets: later today (3 hours on, up to the next half hour, before 20:00),
// tomorrow morning (not before a weekend) and Monday morning (not when tomorrow is Monday).
export function presets(now = new Date()) {
  const found = [];
  const later = new Date(now.getTime() + LATER_TODAY_HOURS * 3600000);
  const past = later.getMinutes() % SLOT_MINUTES !== 0 || later.getSeconds() !== 0 || later.getMilliseconds() !== 0;
  if (past) later.setMinutes(later.getMinutes() + SLOT_MINUTES - (later.getMinutes() % SLOT_MINUTES), 0, 0);
  if (later.toDateString() === now.toDateString() && later.getHours() < LATER_TODAY_CUTOFF_HOUR) {
    found.push({ label: "Later today", time: clock(later), at: later });
  }
  const tomorrow = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1);
  const weekend = tomorrow.getDay() === 0 || tomorrow.getDay() === 6;
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  // getDay: Sunday 0. Days to the next Monday, a whole week on a Monday.
  const toMonday = ((8 - today.getDay()) % 7) || 7;
  const monday = new Date(today.getFullYear(), today.getMonth(), today.getDate() + toMonday);
  const mornings = [
    ["Tomorrow morning", weekend ? null : morning(tomorrow)],
    ["Monday morning", tomorrow.getDay() === 1 ? null : morning(monday)],
  ];
  for (const [label, at] of mornings) if (at && valid(at, now)) found.push({ label, time: weekdayClock(at), at });
  return found;
}

// Why the box cannot be scheduled now, or null.
export function blocker(composer) {
  const { mode } = composer;
  if (mode && mode.initialText !== undefined) return BLOCKED.editing;
  if (mode) return BLOCKED.replies;
  if (chipsOf(composer.key).length > 0) return BLOCKED.files;
  if (mentionsIn(composer).length > 0) return BLOCKED.mentions;
  if (composer.input.value.trim() === "") return BLOCKED.blank;
  return null;
}

function dateInput(type, value) {
  const input = el("input", `composer-schedule-${type}`);
  input.type = type;
  input.value = value;
  input.required = true;
  return input;
}

const dayValue = (date) => `${date.getFullYear()}-${two(date.getMonth() + 1)}-${two(date.getDate())}`;

function defaultTime(now) {
  const next = new Date(now);
  next.setMinutes((Math.floor(now.getMinutes() / TIME_STEP_MINUTES) + 1) * TIME_STEP_MINUTES, 0, 0);
  return next;
}

export function openSchedule(composer) {
  if (!inChat(composer) || composer.chatId === null) return;
  const now = new Date();
  const choices = presets(now);
  const first = choices[0]?.at || defaultTime(now);
  const day = dateInput("date", dayValue(first));
  day.min = dayValue(now);
  day.max = dayValue(new Date(now.getTime() + MAX_DAYS_AHEAD * DAY_MS));
  day.setAttribute("aria-label", "Day");
  const time = dateInput("time", `${two(first.getHours())}:${two(first.getMinutes())}`);
  time.setAttribute("aria-label", "Time");
  const words = el("p", "composer-schedule-words");
  words.setAttribute("aria-live", "polite");
  const reason = blocker(composer);
  const problem = el("p", "composer-schedule-problem", reason || "");
  const chosen = () => {
    const [y, m, d] = day.value.split("-").map(Number);
    const [hh, mm] = time.value.split(":").map(Number);
    if (!y || Number.isNaN(hh) || Number.isNaN(mm)) return null;
    return new Date(y, m - 1, d, hh, mm);
  };
  const say = () => {
    const at = chosen();
    words.textContent = at ? fill(ROW_TIME, { when: inWords(at) }) : BAD_TIME;
  };
  day.addEventListener("input", say);
  time.addEventListener("input", say);
  const presetButtons = choices.map((preset) =>
    textButton(
      "composer-schedule-preset",
      [el("span", "composer-schedule-preset-label", preset.label), el("span", "composer-schedule-preset-time", preset.time)],
      () => {
        day.value = dayValue(preset.at);
        time.value = `${two(preset.at.getHours())}:${two(preset.at.getMinutes())}`;
        say();
      },
    ),
  );
  say();
  const { buttons } = dialog({
    title: TITLE,
    small: true,
    body: el(
      "div",
      "composer-schedule",
      presetButtons.length > 0 ? el("div", "composer-schedule-presets", ...presetButtons) : null,
      el("div", "composer-schedule-fields", day, time),
      words,
      problem,
    ),
    actions: [
      {
        label: CONFIRM,
        primary: true,
        disabled: reason !== null,
        async run() {
          const at = chosen();
          const late = at && !valid(at, new Date());
          problem.textContent = !at ? BAD_TIME : late ? (at <= new Date() ? PAST : TOO_FAR) : "";
          if (!at || late) return false;
          const key = composer.key;
          const text = composer.input.value;
          try {
            // A new id each try: the server answers a known id with its first answer.
            await api("POST", chatPath(composer, "/scheduled"), { text, at: localRfc3339(at), id: sendId() });
          } catch (error) {
            if (error.code === "custom emoji") {
              problem.textContent = SAID[error.code];
              return false;
            }
            if (neverLeft(error)) throw error;
            // Teams may have it: another try here could schedule it twice. The text stays.
            app.failed(error);
            refreshScheduled();
            return toast(MAYBE);
          }
          if (composer.key === key && composer.input.value === text) replaceAll(composer, "");
          refreshScheduled();
        },
      },
    ],
  });
  if (reason === null) time.focus();
  return buttons;
}

// The line over the box: the open chat's scheduled messages.
let line = null;
let listed = [];
// The last read failed: `listed` may lack some.
let unread = false;
let lineChat = null;
let asked = 0;
let dueTimer = null;
let listDialog = null;

export async function refreshScheduled() {
  if (!line) return;
  const chat = lineChat;
  const mine = ++asked;
  clearTimeout(dueTimer);
  let found = [];
  if (chat !== null) {
    try {
      found = await api("GET", `/api/chats/${encodeURIComponent(chat)}/scheduled`);
    } catch (error) {
      if (error.status !== 404) {
        app.failed(error);
        if (mine !== asked) return;
        // Not an empty list: after an unclear answer the user looks here before trying again.
        unread = true;
        drawLine();
        dueTimer = setTimeout(() => line.isConnected && refreshScheduled(), RETRY_MS);
        return;
      }
    }
  }
  if (mine !== asked) return;
  unread = false;
  listed = Array.isArray(found) ? found : [];
  drawLine();
  if (listDialog) listDialog.draw();
  const next = Math.min(...listed.map((item) => Date.parse(item.at)));
  if (Number.isFinite(next)) dueTimer = setTimeout(refreshScheduled, Math.min(Math.max(next - Date.now(), 0) + DUE_SLACK_MS, MAX_TIMER_MS));
}

function drawLine() {
  const count = listed.length === 1 ? "1 scheduled message" : `${listed.length} scheduled messages`;
  const said = [];
  if (listed.length > 0) said.push(textButton("composer-scheduled-line", [icon("schedule_send", 16), el("span", "composer-scheduled-count", count)], openList));
  if (unread) {
    const problem = el("div", "composer-scheduled-line composer-scheduled-unread", el("span", null, UNREAD), textButton("notice-action", "Try again", refreshScheduled));
    problem.setAttribute("role", "status");
    said.push(problem);
  }
  line.replaceChildren(...said);
}

const scheduledPath = (item, chat) => `/api/chats/${encodeURIComponent(chat)}/scheduled/${encodeURIComponent(item.id)}`;
const timeOf = (item) => inWords(new Date(item.at));

function editScheduled(item, chat) {
  const composer = app.composer;
  if (!composer || composer.chatId !== chat) return;
  composer.setMode({
    title: fill(EDITING, { time: timeOf(item) }),
    initialText: item.text,
    async submit(payload) {
      await api("PATCH", scheduledPath(item, chat), { text: payload.text });
      refreshScheduled();
    },
  });
}

async function deleteScheduled(item, chat) {
  const yes = await confirm({
    title: "Delete scheduled message?",
    text: "It will not be sent.",
    action: "Delete",
    danger: true,
  });
  if (!yes) return;
  try {
    await api("DELETE", scheduledPath(item, chat));
  } catch (error) {
    app.failed(error);
  }
  refreshScheduled();
}

function openList() {
  const chat = lineChat;
  const body = el("div", "composer-scheduled-list");
  const draw = () => {
    body.replaceChildren(
      ...listed.map((item) =>
        el(
          "div",
          "composer-scheduled-item",
          el("div", "composer-scheduled-time", fill(ROW_TIME, { when: timeOf(item) })),
          el("div", "composer-scheduled-text", item.text),
          el(
            "div",
            "composer-scheduled-actions",
            // Edited here as plain text: formatting, mentions or pictures would be lost.
            item.editable
              ? textButton("composer-scheduled-edit", "Edit", () => {
                  close();
                  editScheduled(item, chat);
                })
              : el("span", "composer-scheduled-elsewhere", "Edit this in Teams"),
            textButton("composer-scheduled-delete", "Delete", () => deleteScheduled(item, chat)),
          ),
        ),
      ),
    );
    if (listed.length === 0) close();
  };
  const { close } = dialog({ title: "Scheduled messages", body, onClose: () => (listDialog = null) });
  listDialog = { draw };
  draw();
}

strips.push({
  id: "scheduled",
  place: "bottom",
  create() {
    line = el("div", "composer-scheduled");
    return {
      element: line,
      setChat(chat) {
        const id = chat ? chat.id : null;
        if (id === lineChat) return;
        lineChat = id;
        listed = [];
        unread = false;
        drawLine();
        refreshScheduled();
      },
    };
  },
});

// Right click or a long press on send.
composerParts.push({
  id: "schedule-send",
  place: "below",
  visible: inChat,
  create(composer) {
    const send = composer.sendButton;
    send.addEventListener("contextmenu", (event) => {
      // A long press on Android also gives one: onLongPress has it.
      if (event.pointerType === "touch") return;
      event.preventDefault();
      openSchedule(composer);
    });
    onLongPress(send, () => openSchedule(composer));
    return null;
  },
});
