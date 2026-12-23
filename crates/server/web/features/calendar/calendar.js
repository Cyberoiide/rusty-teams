// The calendar (crates/app/src/views/calendar_view.rs, calendar_month.rs): agenda, day, week and
// month. Looking only reads: answers and new events go out from event.js and create.js. What is
// chosen and loaded is kept here and not in the view, which a new sign-in makes again.
import { api } from "../../api.js";
import { el, icon } from "../../dom.js";
import { app, live, rail, views } from "../../registry.js";
import { clock } from "../../time.js";
import { menu } from "../../ui.js";
import { noticeLines, openCreate } from "./create.js";
import { joinButton, openEvent, settleAnswers, titleText, withAnswers } from "./event.js";
import {
  VIEWS, addDays, agendaDays, allDayBars, dayHeading, dayKey, dayOf, daysOf, endOf, isWorkDay,
  isoLocal, lanesOf, longDay, placeDays, readDay, shiftedDay, shortMonth, stepName, titleOf, weekday,
} from "./layout.js";

const VIEW_KEY = "rt.calendar.view";
const PHONE = window.matchMedia("(max-width: 699px)");
// --calendar-hour in calendar.css.
const HOUR = 64;
const BLOCK_GAP = 2;
const MIN_BLOCK_HEIGHT = 14;
// The bars of all-day events, one line and the gap under it; in a month also on a phone.
const BAR_PITCH = 24;
const MONTH_PITCH = 22;
const PHONE_MONTH_PITCH = 20;
// The number of the day in a month, with what is around it.
const MONTH_HEAD = 30;
const COMPACT_HEIGHT = 36;
const SMALL_TITLE_HEIGHT = 20;
// The now line stands this far down when the grid is first shown.
const NOW_BIAS = 1 / 3;
const WORK_START = 7.5;
const MONTH_LINES = 3;
const TICK_MS = 30000;
const RELOAD_MS = 300000;
const BURST_MS = 300;
const KEPT_RANGES = 8;
const ANSWERS = { accepted: "Accepted", tentative: "Tentative", declined: "Declined" };

// `day` is the chosen date as "2026-12-23", `null` for today, also after midnight.
const chosen = { view: null, day: null };
// The last answers, by range.
const loaded = new Map();
let problem = "";
let asked = 0;
let answered = 0;
let gridTop = null;
let burst = null;
// A reload that waited for the page to be looked at.
let missed = false;
let view = null;

function keptView() {
  try {
    const kept = localStorage.getItem(VIEW_KEY);
    if (kept in VIEWS) return kept;
  } catch {
    // Private mode.
  }
  return PHONE.matches ? "agenda" : "week";
}

const today = () => dayOf(new Date());
const day = () => (chosen.day && readDay(chosen.day)) || today();
const shownDays = () => daysOf(chosen.view, day());
const shown = () => view !== null && view.opened && view.main.isConnected;

function range() {
  const days = shownDays();
  return `from=${encodeURIComponent(isoLocal(days[0]))}&to=${encodeURIComponent(isoLocal(addDays(days.at(-1), 1)))}`;
}

async function load() {
  clearTimeout(burst);
  if (!shown()) return;
  missed = document.visibilityState !== "visible";
  if (missed) return;
  const wanted = range();
  const mine = ++asked;
  try {
    const { events } = await api("GET", `/api/calendar?${wanted}`);
    // Of another range by now, or older than what is shown.
    if (mine < answered || wanted !== range()) return;
    answered = mine;
    loaded.delete(wanted);
    loaded.set(wanted, events);
    if (loaded.size > KEPT_RANGES) loaded.delete(loaded.keys().next().value);
    settleAnswers(events);
    problem = "";
  } catch (error) {
    app.failed(error);
    if (mine !== asked) return;
    problem = error.code === "teams not signed in" ? "Teams is not signed in." : "The calendar couldn't be loaded.";
  }
  redraw();
}

// Several updates arrive at once.
function loadSoon() {
  clearTimeout(burst);
  burst = setTimeout(load, BURST_MS);
}

function redraw() {
  if (shown()) view.draw();
}

const page = { reload: load, redraw, shown };

function show(next) {
  Object.assign(chosen, next);
  if (chosen.day === dayKey(today())) chosen.day = null;
  if (next.view) {
    try {
      localStorage.setItem(VIEW_KEY, next.view);
    } catch {
      // Private mode: chosen until the page goes.
    }
  }
  problem = "";
  redraw();
  load();
}

const step = (count) => show({ day: dayKey(shiftedDay(chosen.view, day(), count)) });

function button(className, label, ...content) {
  const node = el("button", className, ...content);
  node.type = "button";
  if (label) {
    node.setAttribute("aria-label", label);
    node.title = label;
  }
  return node;
}

// theme.css has the colors, calendar.css the fills of event_fill and status_bar.
function lookOf(event) {
  const look = ["free", "tentative", "oof"].includes(event.show_as) ? event.show_as : "busy";
  return `calendar-look-${look}${event.cancelled ? " cancelled" : ""}`;
}

// Opens the details. `key` finds the button again after a redraw.
function openButton(className, event, key, ...content) {
  const node = button(className, null, ...content);
  node.dataset.key = `${event.id} ${key}`;
  node.addEventListener("click", () => openEvent(event, page));
  return node;
}

function place(node, { first, last, lane }, columns, pitch, top) {
  node.style.left = `${(first / columns) * 100}%`;
  node.style.width = `${((last - first + 1) / columns) * 100}%`;
  node.style.top = `${top + lane * pitch}px`;
}

function dayHead(date, isToday) {
  const node = el(
    "div",
    isToday ? "calendar-day-head today" : "calendar-day-head",
    el("div", "calendar-day-number", String(date.getDate())),
    el("div", "calendar-day-name", el("span", "calendar-wide", weekday(date)), el("span", "calendar-narrow", weekday(date, true))),
  );
  if (isToday) node.setAttribute("aria-current", "date");
  return node;
}

function allDayRow(placed, events) {
  const bars = allDayBars(placed);
  if (bars.length === 0) return null;
  const lane = el("div", "calendar-all-day-lanes", ...placed.map(() => el("div", "calendar-all-day-cell")));
  lane.style.height = `${BLOCK_GAP + lanesOf(bars) * BAR_PITCH}px`;
  for (const bar of bars) {
    const event = events[bar.index];
    const node = openButton(`calendar-bar ${lookOf(event)}`, event, dayKey(placed[bar.first].day), el("span", "calendar-cut", titleText(event)));
    const slot = el("div", "calendar-bar-slot", node);
    place(slot, bar, placed.length, BAR_PITCH, BLOCK_GAP);
    lane.append(slot);
  }
  return el("div", "calendar-all-day", el("div", "calendar-gutter calendar-all-day-label", "All day"), lane);
}

function eventBlock(event, block, date) {
  const height = Math.max(((block.to - block.from) / 60) * HOUR - BLOCK_GAP, MIN_BLOCK_HEIGHT);
  const small = height < SMALL_TITLE_HEIGHT;
  const compact = height < COMPACT_HEIGHT;
  const organizer = event.organizer ? ` ${event.organizer.name}` : "";
  const text = el("span", "calendar-block-text", el("b", null, titleText(event)), organizer);
  text.style.webkitLineClamp = String(Math.max(Math.floor((height - (compact ? 2 : 6)) / (small ? 14 : 16)), 1));
  const open = openButton("calendar-block-open", event, dayKey(date), text);
  open.title = `${titleText(event)}, ${clock(new Date(event.start))} - ${clock(new Date(event.end))}`;
  const inner = el("div", `calendar-block-fill ${lookOf(event)}`, open, compact ? null : joinButton(event, "calendar-join"));
  inner.classList.toggle("compact", compact);
  inner.classList.toggle("small", small);
  const node = el("div", "calendar-block", inner);
  node.style.top = `${(block.from / 60) * HOUR}px`;
  node.style.height = `${height}px`;
  node.style.left = `${(block.lane / block.lanes) * 100}%`;
  node.style.width = `${100 / block.lanes}%`;
  return node;
}

function hourGrid(days, events) {
  const placed = placeDays(events, days);
  const now = dayKey(today());
  const here = days.some((date) => dayKey(date) === now);
  const hours = el("div", "calendar-gutter calendar-hours");
  for (let hour = 1; hour < 24; hour++) {
    const label = el("div", "calendar-hour-label", clock(new Date(2000, 0, 1, hour)));
    label.style.top = `${hour * HOUR}px`;
    hours.append(label);
  }
  const columns = placed.map(({ day: date, blocks }) => {
    const isToday = dayKey(date) === now;
    const column = el(
      "div",
      isWorkDay(date) ? "calendar-column" : "calendar-column off",
      ...blocks.map((block) => eventBlock(events[block.index], block, date)),
      here ? el("div", isToday ? "calendar-now today" : "calendar-now") : null,
    );
    column.dataset.day = dayKey(date);
    column.addEventListener("dblclick", (event) => {
      if (event.target.closest(".calendar-block")) return;
      const half = Math.floor(((event.clientY - column.getBoundingClientRect().top) / HOUR) * 2);
      const minutes = Math.min(Math.max(half, 0), 47) * 30;
      const time = `${String(Math.floor(minutes / 60)).padStart(2, "0")}:${minutes % 60 ? "30" : "00"}`;
      openCreate(page, { slot: { day: dayKey(date), time } });
    });
    return column;
  });
  const heads = el("div", "calendar-day-heads", el("div", "calendar-gutter"), ...days.map((date) => dayHead(date, dayKey(date) === now)));
  const top = el("div", "calendar-top", heads, allDayRow(placed, events));
  const scroller = el("div", "calendar-scroll", top, el("div", "calendar-grid", hours, ...columns));
  // Kept through a redraw and while the view is away; the first time at now, or before work.
  function settle() {
    if (gridTop === null) {
      const minutes = new Date().getHours() * 60 + new Date().getMinutes();
      const room = scroller.clientHeight - top.offsetHeight;
      gridTop = here ? (minutes / 60) * HOUR - room * NOW_BIAS : WORK_START * HOUR;
    }
    scroller.scrollTop = gridTop;
    scroller.addEventListener("scroll", () => {
      if (scroller.isConnected && scroller.clientHeight > 0) gridTop = scroller.scrollTop;
    });
  }
  return { node: scroller, settle };
}

function monthLine(event, key, time) {
  const content = [time && el("span", "calendar-line-time", time), el("span", "calendar-cut", titleText(event))];
  return openButton(`calendar-bar ${lookOf(event)}${time ? " timed" : ""}`, event, key, ...content);
}

function monthGrid(days, events) {
  const placed = placeDays(events, days);
  const month = day().getMonth();
  const now = dayKey(today());
  const pitch = PHONE.matches ? PHONE_MONTH_PITCH : MONTH_PITCH;
  const weeks = [];
  for (let first = 0; first < placed.length; first += 7) {
    const week = placed.slice(first, first + 7);
    const bars = allDayBars(week);
    const barLines = Math.min(lanesOf(bars), MONTH_LINES);
    const cells = week.map(({ day: date, blocks }, column) => {
      const key = dayKey(date);
      const timed = [...blocks].sort((a, b) => a.from - b.from || a.index - b.index);
      const lines = timed.slice(0, MONTH_LINES - barLines);
      const hiddenBars = bars.filter((bar) => bar.lane >= barLines && bar.first <= column && column <= bar.last).length;
      const hidden = hiddenBars + timed.length - lines.length;
      const number = button("calendar-month-day", longDay(date), el("span", "calendar-month-number", date.getDate() === 1 ? `${shortMonth(date)} 1` : String(date.getDate())));
      number.dataset.key = key;
      if (key === now) number.setAttribute("aria-current", "date");
      const room = el("div", "calendar-month-room");
      room.style.height = `${barLines * pitch - BLOCK_GAP}px`;
      const cell = el(
        "div",
        `calendar-month-cell${date.getMonth() === month ? "" : " other"}${key === now ? " today" : ""}`,
        number,
        barLines > 0 ? room : null,
        ...lines.map(({ index }) => {
          const start = new Date(events[index].start);
          // On the days after the first the start would read as one of that day.
          return monthLine(events[index], key, start < date ? null : clock(start));
        }),
        hidden > 0 ? el("div", "calendar-month-more", `+${hidden} more`) : null,
      );
      cell.dataset.day = key;
      // Anywhere in the cell but on an event; the number is its button for the keyboard.
      cell.addEventListener("click", (event) => {
        if (!event.target.closest(".calendar-bar")) show({ view: "day", day: key });
      });
      return cell;
    });
    const row = el("div", "calendar-month-week", ...cells);
    for (const bar of bars.filter(({ lane }) => lane < barLines)) {
      const slot = el("div", "calendar-bar-slot", monthLine(events[bar.index], dayKey(week[bar.first].day), null));
      place(slot, bar, 7, pitch, MONTH_HEAD);
      row.append(slot);
    }
    weeks.push(row);
  }
  const names = days.slice(0, 7).map((date) => el("div", "calendar-month-name", weekday(date, true)));
  return { node: el("div", "calendar-month", el("div", "calendar-month-names", ...names), ...weeks) };
}

function agendaRow({ event, time }, key) {
  const own = event.response === "organizer";
  const who = own ? "Organizer" : event.organizer?.name;
  const answer = ANSWERS[event.response] || (event.can_respond ? "Respond" : null);
  const more = [who, event.location].filter(Boolean).join(" · ");
  const text = el(
    "span",
    "calendar-agenda-text",
    el("span", "calendar-agenda-subject", titleText(event)),
    more ? el("span", "calendar-agenda-more", more) : null,
  );
  const open = openButton("calendar-agenda-open", event, key, el("span", "calendar-agenda-time", time), text);
  if (answer && !own) open.append(el("span", `calendar-agenda-answer ${event.response}`, answer));
  const row = el("div", `calendar-agenda-row ${lookOf(event)}`, open, joinButton(event, "calendar-join"));
  row.dataset.end = String(endOf(event).getTime());
  return row;
}

function agenda(days, events, known) {
  const found = agendaDays(events, days);
  const node = el(
    "div",
    "calendar-agenda",
    ...found.map(({ day: date, rows }) =>
      el(
        "section",
        "calendar-agenda-day",
        el("h2", "calendar-agenda-heading", dayHeading(date, today())),
        ...rows.map((row) => agendaRow(row, dayKey(date))),
      ),
    ),
    found.length === 0 && known ? el("p", "calendar-empty", "No events in these seven days.") : null,
  );
  return { node };
}

function createView() {
  chosen.view = chosen.view || keptView();
  const title = el("h1", "calendar-title");
  title.setAttribute("aria-live", "polite");
  const todayButton = button("calendar-button outline", "Today", icon("event"), el("span", "calendar-wide", "Today"));
  todayButton.addEventListener("click", () => {
    gridTop = null;
    show({ day: null });
  });
  const back = button("calendar-button square", "", icon("chevron_left"));
  back.addEventListener("click", () => step(-1));
  const forward = button("calendar-button square", "", icon("chevron_right"));
  forward.addEventListener("click", () => step(1));
  const viewName = el("span", "calendar-wide");
  const arrow = icon("keyboard_arrow_down");
  arrow.classList.add("calendar-arrow");
  const viewButton = button("calendar-button", "", icon("grid_view"), viewName, arrow);
  viewButton.setAttribute("aria-haspopup", "menu");
  viewButton.addEventListener("click", () =>
    menu(
      viewButton,
      Object.entries(VIEWS).map(([id, label]) => ({ label, checked: id === chosen.view, run: () => show({ view: id }) })),
    ),
  );
  const create = button("calendar-button primary", "New meeting", icon("add"), el("span", "calendar-wide", "New meeting"));
  create.addEventListener("click", () => openCreate(page));
  const lines = el("div", "calendar-notices");
  const loading = el("div", "calendar-loading", "Loading…");
  const content = el("div", "calendar-content");
  const main = el(
    "main",
    "island calendar-view",
    el("header", "calendar-header", todayButton, back, forward, title, viewButton, create),
    lines,
    content,
    loading,
  );

  const mine = { main, opened: false, draw };
  let drawn = null;
  let timers = [];

  function drawLines() {
    const nodes = noticeLines(page);
    if (problem) {
      const retry = button("notice-action calendar-notice-action", null, "Retry");
      retry.addEventListener("click", load);
      const line = el("div", "calendar-notice problem", el("span", "calendar-notice-text", problem), retry);
      line.setAttribute("role", "alert");
      nodes.push(line);
    }
    const said = nodes.map((node) => `${node.dataset.id || ""} ${node.textContent}`).join("\n");
    // The same lines stay: one drawn again would be read out again.
    if (lines.dataset.said === said) return;
    lines.dataset.said = said;
    lines.replaceChildren(...nodes);
  }

  function drawHeader() {
    title.textContent = titleOf(chosen.view, day());
    const name = stepName(chosen.view);
    for (const [node, label] of [[back, `Go to previous ${name}`], [forward, `Go to next ${name}`], [viewButton, `View: ${VIEWS[chosen.view]}`]]) {
      node.setAttribute("aria-label", label);
      node.title = label;
    }
    viewName.textContent = VIEWS[chosen.view];
  }

  // What the time alone changes: the now line, and what is over.
  function tick() {
    const now = new Date();
    for (const line of content.querySelectorAll(".calendar-now")) {
      line.style.top = `${((now.getHours() * 60 + now.getMinutes()) / 60) * HOUR}px`;
    }
    for (const row of content.querySelectorAll("[data-end]")) row.classList.toggle("over", Number(row.dataset.end) <= now.getTime());
  }

  function draw(force = false) {
    drawLines();
    drawHeader();
    const wanted = range();
    const known = loaded.get(wanted);
    loading.hidden = known !== undefined || problem !== "";
    const events = withAnswers(known || []);
    // A refresh that brought nothing new leaves the page alone: a tap or the focus may be on it.
    const place = [chosen.view, wanted].join();
    const looks = JSON.stringify([place, dayKey(today()), known !== undefined, PHONE.matches, events]);
    if (!force && drawn?.looks === looks) return tick();
    const days = shownDays();
    const make = { agenda, month: monthGrid }[chosen.view] || hourGrid;
    const { node, settle } = make(days, events, known !== undefined);
    const focused = content.contains(document.activeElement) ? document.activeElement.dataset.key : null;
    const top = drawn?.place === place ? content.firstChild.scrollTop : 0;
    content.replaceChildren(node);
    drawn = { place, looks };
    if (settle) settle();
    else node.scrollTop = top;
    if (focused) [...content.querySelectorAll("[data-key]")].find(({ dataset }) => dataset.key === focused)?.focus({ preventScroll: true });
    tick();
  }

  Object.assign(mine, {
    open() {
      mine.opened = true;
      for (const timer of timers) clearInterval(timer);
      let date = dayKey(today());
      timers = [
        setInterval(() => {
          if (!mine.main.isConnected) return mine.close();
          tick();
          if (date === dayKey(today())) return;
          date = dayKey(today());
          show({});
        }, TICK_MS),
        setInterval(load, RELOAD_MS),
      ];
      // Time labels and the notices may have changed while the view was away.
      draw(true);
      load();
    },
    close() {
      mine.opened = false;
      for (const timer of timers) clearInterval(timer);
    },
  });
  view = mine;
  return mine;
}

rail.push({ id: "calendar", order: 40, label: "Calendar", icon: "calendar_month", activeIcon: "calendar_month_fill" });
views.push({ id: "calendar", create: createView });
live.push(
  { id: "calendar", type: "calendar", handle: loadSoon },
  { id: "calendar-resync", type: "resync", handle: loadSoon },
  { id: "calendar-status", type: "status", handle: ({ data }) => data.teams_signed_in && loadSoon() },
);
document.addEventListener("visibilitychange", () => missed && document.visibilityState === "visible" && loadSoon());
// The width decides how the month is drawn.
PHONE.addEventListener("change", redraw);
// Another tab of the app tells of a try, or is through with one.
window.addEventListener("storage", redraw);
