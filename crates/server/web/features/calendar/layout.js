// Dates, labels and places of the calendar, without DOM (crates/app-call-model/src/week_grid.rs
// and agenda.rs). A day is the `Date` of its local midnight and is counted by date, never by 24
// hours: where the clock changes, a day has 23 or 25.
import { handlers } from "../../registry.js";
import { clock } from "../../time.js";

export const VIEWS = { agenda: "Agenda", day: "Day", week: "Week", month: "Month" };
const DAY_MINUTES = 1440;
const MONTH_DAYS = 42;
// Shorter events are drawn, and laid out, this long: the block needs the height.
const MIN_BLOCK_MINUTES = 15;
const WEEKDAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS = [
  "January", "February", "March", "April", "May", "June",
  "July", "August", "September", "October", "November", "December",
];

const pad = (number, size = 2) => String(number).padStart(size, "0");
const minuteOf = (date) => date.getHours() * 60 + date.getMinutes();
const later = (a, b) => (a > b ? a : b);
const sooner = (a, b) => (a < b ? a : b);

export const dayOf = (date) => new Date(date.getFullYear(), date.getMonth(), date.getDate());
export const addDays = (day, count) => new Date(day.getFullYear(), day.getMonth(), day.getDate() + count);
export const dayKey = (date) => `${pad(date.getFullYear(), 4)}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;

// The day of "2026-12-23", or `null`.
export function readDay(key) {
  const [year, month, date] = String(key).split("-").map(Number);
  const day = new Date(year, month - 1, date);
  return dayKey(day) === key ? day : null;
}

// "2026-12-23" and "10:00" on the page's clock; `null` for a time the clock change skips.
export function momentOf(key, time) {
  const day = readDay(key);
  const [hour, minute] = time.split(":").map(Number);
  if (!day) return null;
  const at = new Date(day.getFullYear(), day.getMonth(), day.getDate(), hour, minute);
  return at.getHours() === hour && at.getMinutes() === minute ? at : null;
}

// RFC 3339 with the offset the page's zone has at that moment.
export function isoLocal(date) {
  const east = -date.getTimezoneOffset();
  const offset = `${east < 0 ? "-" : "+"}${pad(Math.floor(Math.abs(east) / 60))}:${pad(Math.abs(east) % 60)}`;
  return `${dayKey(date)}T${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}${offset}`;
}

export const isWorkDay = (day) => day.getDay() !== 0 && day.getDay() !== 6;
// The first day of the week of the regional format: Monday without one.
const weekStartOf = (day) => addDays(day, -((day.getDay() + 7 - (handlers.firstDay?.() ?? 1)) % 7));
const run = (first, count) => Array.from({ length: count }, (_, index) => addDays(first, index));

// The days a view shows when `day` is chosen.
export function daysOf(view, day) {
  if (view === "day") return [day];
  if (view === "agenda") return run(day, 7);
  if (view === "week") return run(weekStartOf(day), 7);
  return run(weekStartOf(new Date(day.getFullYear(), day.getMonth(), 1)), MONTH_DAYS);
}

// One step back (-1) or forward (1). A shorter month takes its last day.
export function shiftedDay(view, day, step) {
  if (view === "day") return addDays(day, step);
  if (view !== "month") return addDays(day, 7 * step);
  const last = new Date(day.getFullYear(), day.getMonth() + step + 1, 0);
  return new Date(last.getFullYear(), last.getMonth(), Math.min(day.getDate(), last.getDate()));
}

export const stepName = (view) => (view === "day" || view === "month" ? view : "week");

// format.rs::calendar_range_label, English.
export function titleOf(view, day) {
  if (view === "month") return `${MONTHS[day.getMonth()]} ${day.getFullYear()}`;
  const days = daysOf(view, day);
  const [first, last] = [days[0], days.at(-1)];
  const [from, to] = [first, last].map((date) => `${MONTHS[date.getMonth()]} ${date.getDate()}`);
  if (days.length === 1) return `${to}, ${last.getFullYear()}`;
  if (first.getFullYear() !== last.getFullYear()) return `${from}, ${first.getFullYear()} - ${to}, ${last.getFullYear()}`;
  if (first.getMonth() !== last.getMonth()) return `${from} - ${to}, ${last.getFullYear()}`;
  return `${from}-${last.getDate()}, ${last.getFullYear()}`;
}

export const weekday = (day, short = false) => WEEKDAYS[day.getDay()].slice(0, short ? 3 : undefined);
export const shortMonth = (day) => MONTHS[day.getMonth()].slice(0, 3);
const monthDay = (day) => (handlers.date ? handlers.date(day, "short") : `${shortMonth(day)} ${day.getDate()}`);

// "Wed, Dec 23, 2026".
export const longDay = (day) =>
  handlers.date ? handlers.date(day, "long") : `${weekday(day, true)}, ${monthDay(day)}, ${day.getFullYear()}`;

// "Today", "Tomorrow", else "Wed, Dec 30".
export function dayHeading(day, today) {
  if (dayKey(day) === dayKey(today)) return "Today";
  if (dayKey(day) === dayKey(addDays(today, 1))) return "Tomorrow";
  return `${weekday(day, true)}, ${monthDay(day)}`;
}

// The first day and the day after the last one of an all-day event, or `null` for one with times.
// One that runs from midnight to midnight is all-day too, whatever its flag says.
export function allDaySpan(event) {
  const start = new Date(event.start);
  const stop = new Date(event.end);
  let first = dayOf(start);
  let end = dayOf(stop);
  if (event.all_day) {
    first = readDay(event.first_day) || first;
    end = readDay(event.end_day) || end;
  } else {
    if (start > first || stop <= start) return null;
    if (stop > end) {
      if (end <= first || minuteOf(stop) < DAY_MINUTES - 1) return null;
      end = addDays(end, 1);
    }
  }
  return { first, end: later(end, addDays(first, 1)) };
}

// Whether the event is on this day. One that ends at midnight is not on the day that starts then.
function isOn(event, span, day) {
  const next = addDays(day, 1);
  if (span) return span.first < next && span.end > day;
  const [start, end] = [new Date(event.start), new Date(event.end)];
  return start < next && (end > day || start >= day);
}

// Minutes of the day by the wall clock.
function minutesOn(event, day) {
  const next = addDays(day, 1);
  const [start, end] = [later(new Date(event.start), day), sooner(new Date(event.end), next)];
  let from = start > day ? minuteOf(start) : 0;
  let to = end < next ? minuteOf(end) : DAY_MINUTES;
  // In the hour that repeats the clock is not ahead at the end: the real length counts.
  if (to <= from) to = Math.min(from + Math.round((end - start) / 60000), DAY_MINUTES);
  to = Math.max(to, from + MIN_BLOCK_MINUTES);
  const over = Math.max(to - DAY_MINUTES, 0);
  return { from: from - over, to: to - over };
}

// Side by side: `lanes` is how many share the width, `lane` the place of this one.
function layOut(spans) {
  const blocks = [...spans].sort((a, b) => a.from - b.from || b.to - a.to || a.index - b.index);
  let cluster = [];
  let clusterEnd = -1;
  let laneEnds = [];
  const close = () => cluster.forEach((block) => (block.lanes = laneEnds.length));
  for (const block of blocks) {
    if (block.from >= clusterEnd) {
      close();
      cluster = [];
      laneEnds = [];
    }
    const free = laneEnds.findIndex((end) => end <= block.from);
    block.lane = free < 0 ? laneEnds.length : free;
    laneEnds[block.lane] = block.to;
    clusterEnd = Math.max(clusterEnd, block.to);
    cluster.push(block);
  }
  close();
  return blocks;
}

// For each day `{ day, allDay, blocks }`, with the events by their index. Declined ones are left out.
export function placeDays(events, days) {
  const spans = events.map(allDaySpan);
  return days.map((day) => {
    const allDay = [];
    const timed = [];
    events.forEach((event, index) => {
      if (event.response === "declined" || !isOn(event, spans[index], day)) return;
      if (spans[index]) allDay.push(index);
      else timed.push({ index, ...minutesOn(event, day) });
    });
    return { day, allDay, blocks: layOut(timed) };
  });
}

// The all-day events of a row of days as bars `{ index, first, last, lane }`, columns included.
export function allDayBars(placed) {
  const bars = [];
  placed.forEach(({ allDay }, column) => {
    for (const index of allDay) {
      if (column > 0 && placed[column - 1].allDay.includes(index)) continue;
      let last = column;
      while (last + 1 < placed.length && placed[last + 1].allDay.includes(index)) last += 1;
      bars.push({ index, first: column, last });
    }
  });
  bars.sort((a, b) => a.first - b.first || b.last - a.last || a.index - b.index);
  const laneEnds = [];
  for (const bar of bars) {
    const free = laneEnds.findIndex((last) => last < bar.first);
    bar.lane = free < 0 ? laneEnds.length : free;
    laneEnds[bar.lane] = bar.last;
  }
  return bars;
}

export const lanesOf = (bars) => bars.reduce((most, bar) => Math.max(most, bar.lane + 1), 0);

export const endOf = (event) => allDaySpan(event)?.end || new Date(event.end);

function agendaTime(event, span, day) {
  const next = addDays(day, 1);
  const [start, end] = [new Date(event.start), new Date(event.end)];
  if (span) return "All day";
  if (start < day) return end < next ? `Until ${clock(end)}` : "All day";
  return end <= next ? `${clock(start)} - ${clock(end)}` : `From ${clock(start)}`;
}

// The days that have something, each with its rows `{ event, time }`: all-day first, then by time.
export function agendaDays(events, days) {
  const known = events.map((event) => ({ event, span: allDaySpan(event) }));
  known.sort(
    (a, b) =>
      Number(!a.span) - Number(!b.span) ||
      new Date(a.event.start) - new Date(b.event.start) ||
      new Date(a.event.end) - new Date(b.event.end),
  );
  return days
    .map((day) => ({
      day,
      rows: known
        .filter(({ event, span }) => isOn(event, span, day))
        .map(({ event, span }) => ({ event, time: agendaTime(event, span, day) })),
    }))
    .filter(({ rows }) => rows.length > 0);
}

// calendar_event_dialog.rs::peek_when_label.
export function whenLabel(event) {
  const span = allDaySpan(event);
  if (span) {
    const last = addDays(span.end, -1);
    const days = last > span.first ? `${longDay(span.first)} - ${longDay(last)}` : longDay(span.first);
    return `All day · ${days}`;
  }
  const [start, end] = [new Date(event.start), new Date(event.end)];
  const oneDay = end <= addDays(dayOf(start), 1);
  return `${longDay(start)} ${clock(start)} - ${oneDay ? "" : `${longDay(end)} `}${clock(end)}`;
}

// The wall clock of `zone` at `date`: `{ key, minute }`.
function wallIn(date, zone) {
  const format = new Intl.DateTimeFormat("en-US", {
    timeZone: zone, hourCycle: "h23",
    year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit",
  });
  const part = Object.fromEntries(format.formatToParts(date).map(({ type, value }) => [type, value]));
  return { key: `${part.year}-${part.month}-${part.day}`, minute: Number(part.hour) * 60 + Number(part.minute) };
}

// "04:00 - 05:00 in America/New_York" when that zone's clock shows another time than the page's.
export function ownZoneLabel(event, zone) {
  if (!zone || allDaySpan(event)) return null;
  try {
    const [start, end] = [new Date(event.start), new Date(event.end)];
    const [from, to] = [wallIn(start, zone), wallIn(end, zone)];
    if (from.key === dayKey(start) && from.minute === minuteOf(start)) return null;
    // On a day without a clock change, so that `clock` gives every time.
    const label = ({ minute }) => clock(new Date(2000, 0, 1, 0, minute));
    const day = from.key === dayKey(start) ? "" : `${longDay(readDay(from.key))} `;
    return `${day}${label(from)} - ${label(to)} in ${zone}`;
  } catch {
    // A name this browser does not know.
    return null;
  }
}
