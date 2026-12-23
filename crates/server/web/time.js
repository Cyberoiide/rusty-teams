// Time labels with the desktop app's rules (app_base::format, English).
import { handlers } from "./registry.js";

const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS = [
  "January", "February", "March", "April", "May", "June",
  "July", "August", "September", "October", "November", "December",
];
const WEEKDAY_WINDOW_DAYS = 6;
const DAY_MS = 86400000;

const pad = (number) => String(number).padStart(2, "0");

export function clock(date) {
  if (handlers.clock) return handlers.clock(date);
  return `${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function dayStart(date) {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate());
}

// Rounded, so a daylight saving day still counts as one day.
function daysAgo(date, now = new Date()) {
  return Math.round((dayStart(now) - dayStart(date)) / DAY_MS);
}

export function sameDay(a, b) {
  return daysAgo(a, b) === 0;
}

// The chat list: the time today, the weekday this week, else "Dec 3".
export function listTime(iso) {
  if (!iso) return "";
  const date = new Date(iso);
  const ago = daysAgo(date);
  if (ago <= 0) return clock(date);
  if (ago <= WEEKDAY_WINDOW_DAYS) return WEEKDAYS[date.getDay()];
  if (handlers.date) return handlers.date(date, "short");
  return `${MONTHS[date.getMonth()].slice(0, 3)} ${date.getDate()}`;
}

// A day separator: "Today", "Yesterday", else "Tue, December 22, 2026".
export function dayLabel(date) {
  const ago = daysAgo(date);
  if (ago === 0) return "Today";
  if (ago === 1) return "Yesterday";
  if (handlers.date) return handlers.date(date, "long");
  return `${WEEKDAYS[date.getDay()]}, ${MONTHS[date.getMonth()]} ${date.getDate()}, ${date.getFullYear()}`;
}
