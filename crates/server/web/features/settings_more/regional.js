// The regional format: region, clock and first day of the week, kept in this browser. Ported from
// app_base::regional (`resolve`) and app_base::format (`date_style`, the labels), English names.
// "Automatic" keeps the page's own labels (time.js), as the desktop app does with no format set.
import { handlers } from "../../registry.js";

const KEY = "settings_more.regional";
const MONTHS = [
  "January", "February", "March", "April", "May", "June",
  "July", "August", "September", "October", "November", "December",
];
const WEEKDAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

// Region::format_locale, with the names of regional.region in the locale files.
export const REGIONS = [
  ["AU", "en-AU", "Australia"], ["AT", "de-AT", "Austria"], ["BR", "pt-BR", "Brazil"],
  ["CA", "en-CA", "Canada"], ["CZ", "cs-CZ", "Czechia"], ["DK", "da-DK", "Denmark"],
  ["FI", "fi-FI", "Finland"], ["FR", "fr-FR", "France"], ["DE", "de-DE", "Germany"],
  ["IN", "en-IN", "India"], ["IE", "en-IE", "Ireland"], ["IT", "it-IT", "Italy"],
  ["JP", "ja-JP", "Japan"], ["NL", "nl-NL", "Netherlands"], ["NO", "nb-NO", "Norway"],
  ["PL", "pl-PL", "Poland"], ["ES", "es-ES", "Spain"], ["SE", "sv-SE", "Sweden"],
  ["CH", "de-CH", "Switzerland"], ["GB", "en-GB", "United Kingdom"], ["US", "en-US", "United States"],
].map(([code, locale, name]) => ({ code, locale, name }));

export const CLOCKS = ["auto", "24", "12"];
// FIRST_DAY_CHOICES of settings/regional.rs: Monday, Sunday, Saturday.
export const FIRST_DAYS = [1, 0, 6];

const TWELVE_HOUR = ["en-us", "en-ca", "en-ph", "en-au", "en-nz", "en-in"];
const LOWER_MERIDIEM = ["en-au", "en-nz", "en-in"];
const MONTH_FIRST = ["en-us", "en-ph", "en-ca"];
const DOTTED = ["de", "da", "nb", "no", "fi", "cs", "sk"];
const PADDED_DOT = ["ru", "pl", "tr", "uk"];
const SUNDAY_FIRST = ["en-us", "en-ca", "en-ph", "en-au", "en-nz", "en-in", "ja", "ko", "zh-tw", "he", "pt-br", "es-mx", "zh-hk"];

const pad = (number) => String(number).padStart(2, "0");

// format::date_style for one locale.
export function dateStyle(locale) {
  const tag = locale.toLowerCase();
  const language = tag.split("-")[0];
  const day = (date) => date.getDate();
  const month = (date) => date.getMonth() + 1;
  let dayMonth = (date) => `${pad(day(date))}/${pad(month(date))}`;
  let monthFirst = false;
  let dotted = false;
  if (MONTH_FIRST.includes(tag) || language === "ja" || language === "zh") {
    dayMonth = (date) => `${month(date)}/${day(date)}`;
    monthFirst = true;
  } else if (language === "nl") dayMonth = (date) => `${day(date)}-${month(date)}`;
  else if (language === "sv") dayMonth = (date) => `${day(date)}/${month(date)}`;
  else if (DOTTED.includes(language)) {
    dayMonth = (date) => `${day(date)}.${month(date)}.`;
    dotted = true;
  } else if (PADDED_DOT.includes(language)) dayMonth = (date) => `${pad(day(date))}.${pad(month(date))}`;
  return {
    twelveHour: TWELVE_HOUR.includes(tag),
    lowerMeridiem: LOWER_MERIDIEM.includes(tag),
    dayMonth,
    monthFirst,
    dotted,
    firstDay: SUNDAY_FIRST.includes(tag) || SUNDAY_FIRST.includes(language) ? 0 : 1,
  };
}

// A stored value that is not one of the choices falls back to automatic, field by field.
export function readPrefs(text) {
  let saved = {};
  try {
    saved = JSON.parse(text) || {};
  } catch {
    saved = {};
  }
  return {
    region: REGIONS.some(({ code }) => code === saved.region) ? saved.region : null,
    clock: CLOCKS.includes(saved.clock) ? saved.clock : "auto",
    firstDay: FIRST_DAYS.includes(saved.firstDay) ? saved.firstDay : null,
  };
}

// regional::resolve: the region sets the patterns, the clock and first day may be set on their own.
// `date` is `null` without a region: the page draws those labels its own way.
export function resolve(prefs) {
  const region = REGIONS.find(({ code }) => code === prefs.region);
  const style = region ? dateStyle(region.locale) : null;
  const twelveHour = prefs.clock === "auto" ? Boolean(style?.twelveHour) : prefs.clock === "12";
  const lower = twelveHour && Boolean(style?.lowerMeridiem);
  const clock = (date) => {
    if (!twelveHour) return `${pad(date.getHours())}:${pad(date.getMinutes())}`;
    const meridiem = date.getHours() < 12 ? "AM" : "PM";
    return `${date.getHours() % 12 || 12}:${pad(date.getMinutes())} ${lower ? meridiem.toLowerCase() : meridiem}`;
  };
  // format::long_date_label, and day_label's "Tue, " before it.
  const longDate = (date) => {
    const [day, month, year] = [date.getDate(), MONTHS[date.getMonth()], date.getFullYear()];
    if (style.monthFirst) return `${month} ${day}, ${year}`;
    return style.dotted ? `${day}. ${month} ${year}` : `${day} ${month} ${year}`;
  };
  const date = (when, length) =>
    length === "long" ? `${WEEKDAYS[when.getDay()].slice(0, 3)}, ${longDate(when)}` : style.dayMonth(when);
  return { clock, date: style ? date : null, firstDay: prefs.firstDay ?? style?.firstDay ?? 1 };
}

// What the page's labels use: a handler only for what differs from the page's own way.
export function handlersOf(prefs) {
  const resolved = resolve(prefs);
  const set = prefs.region !== null;
  return {
    clock: set || prefs.clock !== "auto" ? resolved.clock : null,
    date: resolved.date,
    firstDay: set || prefs.firstDay !== null ? () => resolved.firstDay : null,
  };
}

export const weekday = (day) => WEEKDAYS[day];

let prefs = { region: null, clock: "auto", firstDay: null };

export const current = () => prefs;

// Sets the labels of the whole page; the caller redraws.
export function apply(next) {
  prefs = next;
  Object.assign(handlers, handlersOf(prefs));
}

export function load() {
  let text = null;
  try {
    text = localStorage.getItem(KEY);
  } catch {
    text = null;
  }
  apply(readPrefs(text));
}

export function save(next) {
  try {
    localStorage.setItem(KEY, JSON.stringify(next));
  } catch {
    // Private mode: the choice lasts until the page closes.
  }
  apply(next);
}
