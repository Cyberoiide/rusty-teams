// One event (crates/app/src/views/calendar_event_dialog.rs): joining it, its details, and the
// answer to the invitation. Looking sends nothing; an answer goes out on a tap on its button.
import { api, sendId } from "../../api.js";
import { face } from "../../avatar.js";
import { el, icon } from "../../dom.js";
import { app } from "../../registry.js";
import { renderSpans, safeHref } from "../../spans.js";
import { dialog, toast } from "../../ui.js";
import { ownZoneLabel, whenLabel } from "./layout.js";

const encode = encodeURIComponent;
const JOIN_HOSTS = new Set(["teams.microsoft.com", "teams.cloud.microsoft"]);
const AVATAR_SIZE = 28;
// A button that reaches others does nothing this soon after it came under the finger.
export const ARM_MS = 400;
// The calendar service still gives the old answer for a while.
const GIVEN_SHOWN_MS = 60000;
const REPLIES = [
  { reply: "accept", response: "accepted", label: "Accept", done: "Accepted" },
  { reply: "tentative", response: "tentative", label: "Tentative", done: "Tentative" },
  { reply: "decline", response: "declined", label: "Decline", done: "Declined" },
];
const GROUPS = { accepted: "Accepted", tentative: "Tentative", declined: "Declined", none: "Didn't respond" };
const NOT_SENT_CODES = ["not sent", "teams not signed in", "body", "id"];
const ANSWER_FIELDS = ["response", "event"];

// True only when the server or the login in front of it says that nothing went to Teams. `fields`
// are the codes of the route's own checks.
export function neverSent(error, fields) {
  return error.name === "AuthError" || error.name === "LoginExpired" || [...NOT_SENT_CODES, ...fields].includes(error.code);
}

export const titleText = (event) => `${event.cancelled ? "Canceled: " : ""}${event.subject || "(No title)"}`;

// `{ href, host, join }`: only a Teams address is one to join, any other web address is a link.
export function joinTarget(raw) {
  try {
    const url = new URL(raw);
    if (url.protocol !== "https:" && url.protocol !== "http:") return null;
    const join = url.protocol === "https:" && JOIN_HOSTS.has(url.host) && !url.username && !url.password;
    return { href: url.href, host: url.host, join };
  } catch {
    return null;
  }
}

function outside(node, href) {
  node.href = href;
  node.target = "_blank";
  node.rel = "noopener noreferrer";
  return node;
}

export function joinButton(event, className) {
  const target = event.cancelled ? null : joinTarget(event.join_url);
  if (!target || !target.join) return null;
  const node = outside(el("a", className, "Join"), target.href);
  node.setAttribute("aria-label", `Join ${titleText(event)}`);
  return node;
}

function joinLine(event) {
  const button = joinButton(event, "dialog-button primary calendar-details-join");
  const target = event.cancelled || button ? null : joinTarget(event.join_url);
  return button || (target && el("div", "calendar-line", icon("link", 16), outside(el("a", "link", target.host), target.href)));
}

function locationText(text) {
  const node = el("span", "calendar-line-text");
  let end = 0;
  for (const found of text.matchAll(/https?:\/\/[^\s<>"]+/gi)) {
    const address = found[0].replace(/[.,;:!?)\]'»]+$/, "");
    const href = safeHref(address);
    if (!href) continue;
    node.append(text.slice(end, found.index), outside(el("a", "link", address), href));
    end = found.index + address.length;
  }
  node.append(text.slice(end));
  return node;
}

const line = (glyph, ...content) => el("div", "calendar-line", icon(glyph, 16), ...content);
const lineText = (text) => el("span", "calendar-line-text", text);

function people(attendees) {
  const count = new Map();
  for (const { name } of attendees) count.set(name, (count.get(name) || 0) + 1);
  const row = (one) =>
    el(
      "div",
      "calendar-person",
      face(null, one.name || one.mail, AVATAR_SIZE),
      el(
        "div",
        "calendar-person-text",
        el("div", "calendar-person-name", one.name || one.mail || "Unknown"),
        one.mail && count.get(one.name) > 1 ? el("div", "calendar-person-more", one.mail) : null,
        one.required ? null : el("div", "calendar-person-more", "Optional"),
      ),
    );
  return Object.entries(GROUPS).map(([response, label]) => {
    const members = attendees.filter((one) => (one.response in GROUPS ? one.response : "none") === response);
    if (members.length === 0) return null;
    return el("section", "calendar-group", el("h3", "calendar-heading", `${label}: ${members.length}`), ...members.map(row));
  });
}

// What was answered here, by event or series id, shown over the loaded answer until that says the
// same. Kept by the page: signing in again makes a new view.
const given = new Map();
// The events, and series, with an answer on its way.
const answering = new Set();
// The details on the screen.
let open = null;

export function withAnswers(events) {
  const now = performance.now();
  for (const [id, { until }] of given) if (until <= now) given.delete(id);
  return events.map((event) => {
    const answer = event.can_respond && (given.get(event.id) || given.get(event.master));
    return answer ? { ...event, response: answer.response } : event;
  });
}

// The list as the server gives it now.
export function settleAnswers(events) {
  for (const [id, { response }] of given) {
    const own = events.filter((event) => event.id === id || event.master === id);
    if (own.length > 0 && own.every((event) => event.response === response)) given.delete(id);
  }
}

// `page` is the calendar: `reload()` and `redraw()`.
async function answer(event, { reply, response, done }, { whole, notify, close, page }) {
  const target = whole ? event.master : event.id;
  const ids = [event.id, event.master].filter(Boolean);
  for (const id of ids) answering.add(id);
  open?.draw();
  let problem = null;
  let sent = false;
  try {
    // Without the uid an occurrence is never looked up by it, which could find its series.
    const uid = whole || event.series || event.master ? null : event.uid;
    await api("POST", "/api/calendar/response", { id: sendId(), event: target, response: reply, notify, uid });
    sent = true;
  } catch (error) {
    app.failed(error);
    if (neverSent(error, ANSWER_FIELDS)) {
      problem = error.code === "teams not signed in" ? "Teams is not signed in." : "Your response could not be sent.";
    }
  }
  for (const id of ids) answering.delete(id);
  if (sent) {
    // An answer to the series replaces the ones to its occurrences.
    for (const [id, old] of given) if (whole && old.master === target) given.delete(id);
    given.set(target, { response, master: event.master, until: performance.now() + GIVEN_SHOWN_MS });
    setTimeout(page.redraw, GIVEN_SHOWN_MS + 50);
  }
  // The dialog may be closed, or be another one of the same event by now.
  const here = open !== null && open.id() === event.id && open.shown();
  if (!here) open?.draw();
  if (problem) {
    if (here) open.draw({ problem });
    else toast(problem);
    return;
  }
  close();
  if (here) open.draw(sent ? { response } : {});
  toast(sent ? done : "Your response may have been sent. The calendar is loaded again.");
  page.redraw();
  page.reload();
}

function answerPart(state, options) {
  let laidOutAt = 0;
  let whole = false;
  const problem = el("p", "calendar-problem");
  problem.setAttribute("role", "alert");
  const buttons = REPLIES.map((choice) => {
    const button = el("button", "dialog-button calendar-reply", choice.label);
    button.type = "button";
    button.addEventListener("click", () => {
      if (performance.now() - laidOutAt < ARM_MS) return;
      answer(state.event, choice, { ...options, whole, notify: notify.checked });
    });
    return { button, choice };
  });
  const scope = el("div", "calendar-scope");
  scope.setAttribute("role", "radiogroup");
  scope.setAttribute("aria-label", "Series");
  for (const [label, all] of [["This occurrence", false], ["Entire series", true]]) {
    const input = el("input");
    input.type = "radio";
    input.name = "calendar-scope";
    input.checked = !all;
    input.addEventListener("change", () => {
      whole = all;
      draw("");
    });
    scope.append(el("label", "calendar-check", input, el("span", null, label)));
  }
  const notify = el("input");
  notify.type = "checkbox";
  notify.checked = true;
  const element = el(
    "div",
    "calendar-answer",
    scope,
    el("div", "calendar-replies", ...buttons.map(({ button }) => button)),
    el("label", "calendar-check", notify, el("span", null, "Email organizer")),
    problem,
  );

  // Without `said` the line under the buttons stays.
  function draw(said) {
    const { event } = state;
    laidOutAt = performance.now();
    element.hidden = !event.can_respond;
    scope.hidden = !(event.series && event.master);
    const busy = answering.has(event.id) || answering.has(event.master);
    for (const { button, choice } of buttons) {
      const current = !whole && event.response === choice.response;
      button.hidden = whole && choice.reply === "tentative";
      button.disabled = busy || current;
      button.classList.toggle("current", current);
      button.setAttribute("aria-pressed", String(current));
    }
    if (said !== undefined) problem.textContent = said;
  }
  return { element, draw };
}

// Opens with what the list knows of the event; its details are asked for.
export function openEvent(listed, page) {
  const state = { event: listed };
  const facts = el("div", "calendar-facts");
  const more = el("div", "calendar-more", el("p", "calendar-quiet", "Loading…"));
  const reply = answerPart(state, { page, close: () => shut.close() });
  const content = el("div", "calendar-details", facts, reply.element, more);
  const shown = () => content.closest("dialog")?.open === true;

  function drawFacts() {
    const { event } = state;
    const zone = ownZoneLabel(event, event.zone);
    facts.replaceChildren(
      ...[
        line("schedule", el("span", "calendar-line-text", el("div", null, whenLabel(event)), zone && el("div", "calendar-quiet", zone))),
        event.series ? line("refresh", lineText("Series")) : null,
        event.location ? line("location_on", locationText(event.location)) : null,
        event.organizer ? line("person", lineText(event.organizer.name)) : null,
        joinLine(event),
      ].filter(Boolean),
    );
  }

  function drawMore({ attendees = [], body = [] }) {
    const text = el("div", "body calendar-body", renderSpans(body));
    more.replaceChildren(...people(attendees).filter(Boolean), body.length > 0 ? text : "");
  }

  const mine = {
    id: () => state.event.id,
    shown,
    draw({ response = state.event.response, problem = "" } = {}) {
      state.event = { ...state.event, response };
      reply.draw(problem);
    },
  };
  open = mine;
  drawFacts();
  reply.draw();
  const shut = dialog({
    title: titleText(listed),
    body: content,
    onClose() {
      if (open === mine) open = null;
    },
  });

  // As for an answer: an occurrence looked up by its uid could find its series.
  const uid = listed.uid && !listed.series && !listed.master ? `&uid=${encode(listed.uid)}` : "";
  // In the query: a proxy may refuse the `%2F` of an id in a path.
  api("GET", `/api/calendar/event?id=${encode(listed.id)}${uid}`).then(
    (details) => {
      if (!shown()) return;
      const known = Object.entries(details).filter(([, value]) => value !== null);
      state.event = { ...state.event, ...Object.fromEntries(known), response: state.event.response };
      drawFacts();
      drawMore(details);
      reply.draw();
    },
    (error) => {
      app.failed(error);
      if (shown()) more.replaceChildren(el("p", "calendar-quiet", "The details couldn't be loaded."));
    },
  );
}
