// Calls (crates/app/src/views/calls_page.rs, join_dialog.rs): the call history, and links that
// open calls and meetings in Teams. Nothing here calls anyone: Teams opens its own screen, on a tap
// on a link that says what it opens. Looking at the history reads only and marks nothing read.
// Every address the page opens passes the calendar's Teams link check, after the server's.
import { api, sendId } from "../../api.js";
import { face } from "../../avatar.js";
import { chatHref, el, icon } from "../../dom.js";
import { app, guard, headerActions, live, rail, views } from "../../registry.js";
import { listTime } from "../../time.js";
import { dialog, toast } from "../../ui.js";
import { ARM_MS, joinTarget, neverSent } from "../calendar/event.js";

const encode = encodeURIComponent;
const AVATAR_SIZE = 36;
const RESOLVE_MS = 250;
const CALLABLE = new Set(["oneonone", "group"]);
const FILTERS = [
  { id: "all", label: "All", empty: "No calls yet", admits: () => true },
  { id: "missed", label: "Missed", empty: "No missed calls", admits: (call) => call.missed },
  { id: "incoming", label: "Incoming", empty: "No incoming calls", admits: (call) => call.incoming && !call.missed },
  { id: "outgoing", label: "Outgoing", empty: "No outgoing calls", admits: (call) => !call.incoming },
];
const RESOLVE_PROBLEMS = {
  host: "Only Teams meeting links open here. This one goes somewhere else, so it was not opened.",
  link: "This Teams link is not a meeting link.",
  id: "Enter the meeting ID from the invitation.",
};
const OFFLINE = "Not connected to Teams yet";

const kindOf = (chat) => (chat && chat.kind ? chat.kind.toLowerCase() : "");

// The address when the page may open it, else null.
function teamsHref(raw) {
  const target = raw ? joinTarget(raw) : null;
  return target && target.join ? target.href : null;
}

function button(className, label, ...children) {
  const node = el("button", className, ...children);
  node.type = "button";
  if (label) {
    node.title = label;
    node.setAttribute("aria-label", label);
  }
  return node;
}

// A link that opens Teams in a new tab, or in the Teams app on a phone. It does nothing this soon
// after it came under the finger, and `then` runs once it was followed.
function teamsLink(label, href, then) {
  const node = el("a", "dialog-button primary calls-open", label);
  node.target = "_blank";
  node.rel = "noopener noreferrer";
  const shown = performance.now();
  node.addEventListener("click", (event) => {
    if (!node.href || performance.now() - shown < ARM_MS) return event.preventDefault();
    // After the browser followed it.
    if (then) setTimeout(then, 0);
  });
  setHref(node, href);
  return node;
}

function setHref(node, href) {
  const safe = teamsHref(href);
  if (safe) node.href = safe;
  else node.removeAttribute("href");
  node.classList.toggle("disabled", !safe);
  node.setAttribute("aria-disabled", String(!safe));
}

function failText(error) {
  if (error.code === "teams not signed in") return OFFLINE;
  return "Teams did not answer. Try again in a moment.";
}

// What a call or join button of a chat opens: the people first, then a link that names them.
async function chatDialog(chat, what) {
  const title = { audio: "Audio call", video: "Video call", join: "Join meeting" }[what];
  const body = el("div", "calls-dialog", el("p", "dialog-text", "Getting the link from Teams…"));
  const box = dialog({ title, small: true, body });
  let links;
  try {
    links = await api("GET", `/api/chats/${encode(chat.id)}/call-links`);
  } catch (error) {
    if (error.status !== 503) app.failed(error);
    body.replaceChildren(el("p", "dialog-text", failText(error)));
    return;
  }
  body.replaceChildren(...dialogLines(links, what, box.close));
}

function dialogLines(links, what, close) {
  const text = (line) => el("p", "dialog-text", line);
  if (what === "join") {
    const href = teamsHref(links.join);
    if (!href) return [text("Teams has no join link for this meeting.")];
    return [text("Opens the meeting in Teams. You choose your camera and microphone there."), teamsLink("Join", href, close)];
  }
  const count = links.people || 0;
  if (count === 0) return [text("There is nobody else in this chat to call.")];
  if (links.too_many) return [text(`Teams calls at most 20 people from a chat, and this one has ${count}. Start a meeting instead.`)];
  const href = teamsHref(links[what]);
  if (!href) return [text("Teams did not give the address of everyone in this chat, so the call opens only from Teams.")];
  const kind = what === "video" ? "Video call" : "Call";
  const names = (links.names || []).join(", ");
  if (count === 1) return [text(`Opens Teams to call ${names}.`), teamsLink(`${kind} in Teams`, href, close)];
  return [text(`This calls ${count} people: ${names}.`), teamsLink(`${kind} ${count} people`, href, close)];
}

const callable = (chat) => CALLABLE.has(kindOf(chat)) && (chat.members || []).length > 0;
headerActions.push(
  {
    id: "calls-video",
    // At the end of the header, as Teams has them.
    order: 200,
    label: "Video call",
    icon: "videocam",
    visible: (chat) => guard(() => callable(chat), false),
    run: (chat) => guard(() => void chatDialog(chat, "video")),
  },
  {
    id: "calls-audio",
    order: 201,
    label: "Audio call",
    icon: "call",
    visible: (chat) => guard(() => callable(chat), false),
    run: (chat) => guard(() => void chatDialog(chat, "audio")),
  },
  {
    id: "calls-join",
    order: 200,
    label: "Join meeting",
    icon: "videocam",
    visible: (chat) => guard(() => kindOf(chat) === "meeting", false),
    run: (chat) => guard(() => void chatDialog(chat, "join")),
  },
);

// Join with a meeting ID (join_dialog.rs). A pasted invitation works too; what is typed is only
// parsed, by the server, and never fetched.
function openJoin() {
  const field = (label, input) => el("label", "calls-field", el("span", "calls-label", label), input);
  const meetingId = el("input", "picker-input calls-input");
  meetingId.placeholder = "123 456 789 012";
  const passcode = el("input", "picker-input calls-input");
  passcode.placeholder = "Passcode (if the invitation has one)";
  for (const input of [meetingId, passcode]) {
    input.autocomplete = "off";
    input.spellcheck = false;
    input.setAttribute("autocapitalize", "off");
  }
  const said = el("p", "calls-said");
  said.setAttribute("role", "status");
  let box = null;
  const join = teamsLink("Join", null, () => box.close());
  box = dialog({
    title: "Join with a meeting ID",
    small: true,
    body: el("div", "calls-dialog", field("Meeting ID", meetingId), field("Passcode", passcode), said, join),
  });
  let asked = 0;
  let timer = 0;
  function ask() {
    asked += 1;
    const mine = asked;
    clearTimeout(timer);
    setHref(join, null);
    said.textContent = "";
    if (!meetingId.value.trim()) return;
    timer = setTimeout(async () => {
      try {
        const { url } = await api("POST", "/api/meetings/resolve", { text: meetingId.value, passcode: passcode.value });
        if (mine !== asked) return;
        setHref(join, url);
        if (!teamsHref(url)) said.textContent = RESOLVE_PROBLEMS.host;
      } catch (error) {
        if (mine !== asked) return;
        said.textContent = RESOLVE_PROBLEMS[error.code] || "That did not work. Try again.";
        if (!RESOLVE_PROBLEMS[error.code]) app.failed(error);
      }
    }, RESOLVE_MS);
  }
  for (const input of [meetingId, passcode]) {
    input.addEventListener("input", ask);
    input.addEventListener("keydown", (event) => {
      if (event.key === "Enter" && join.href) join.click();
    });
  }
  meetingId.focus();
}

// Meet now: a new meeting nobody is invited to, then its link to copy or open.
let making = false;
async function meetNow(trigger) {
  if (making) return;
  making = true;
  trigger.disabled = true;
  try {
    const { url } = await api("POST", "/api/meetings/now", { id: sendId() });
    showMeeting(url);
  } catch (error) {
    // Only the server's own code: a proxy's 503 says nothing of whether the meeting was made.
    if (error.code === "teams not signed in") toast(OFFLINE);
    else if (error.code === "link") toast("The meeting was made, but Teams gave a link this app does not open. Find it in Teams.");
    else if (neverSent(error, [])) {
      toast("Could not start the meeting");
      app.failed(error);
    } else {
      // No second try from here: it would make a second meeting.
      dialog({
        title: "Meet now",
        small: true,
        body: el("p", "dialog-text", "Teams did not answer in time. The meeting may have been made: look in Teams before you start another one."),
        actions: [{ label: "OK", primary: true }],
      });
    }
  } finally {
    making = false;
    trigger.disabled = false;
  }
}

function showMeeting(url) {
  const href = teamsHref(url);
  if (!href) return toast("The meeting was made, but Teams gave a link this app does not open. Find it in Teams.");
  const link = el("p", "calls-link", href);
  const copy = button("dialog-button calls-copy", null, icon("content_copy", 16), "Copy link");
  copy.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(href);
      toast("Link copied");
    } catch {
      // Plain http has no clipboard: the link stays selectable.
      getSelection().selectAllChildren(link);
    }
  });
  let box = null;
  const open = teamsLink("Open in Teams", href, () => box.close());
  box = dialog({
    title: "Meet now",
    small: true,
    body: el("div", "calls-dialog", el("p", "dialog-text", "Your meeting is ready. Nobody is invited: share the link."), link, el("div", "calls-buttons", copy, open)),
  });
}

// One line of the history (call_row of calls_page.rs). Names come from other people: text only.
function callRow(call) {
  const avatar = call.meeting ? el("span", "avatar calls-meeting-face", icon("videocam", 16)) : face(call.user_id, call.title, AVATAR_SIZE);
  if (call.meeting) avatar.style.width = avatar.style.height = `${AVATAR_SIZE}px`;
  const text = el(
    "div",
    "calls-text",
    el("div", "calls-top", el("span", "calls-name", call.title || ""), el("span", "calls-time", listTime(call.started))),
    el("div", "calls-subline", call.subline || ""),
  );
  const chat = call.chat ? { id: call.chat } : null;
  const actions = [];
  if (chat && !call.meeting) {
    const back = button("calls-row-action", "Call back", icon("call", 20));
    back.addEventListener("click", () => chatDialog(chat, "audio"));
    actions.push(back);
  }
  if (chat) {
    const open = el("a", "calls-row-action", icon("chat_bubble", 20));
    open.href = chatHref(chat.id);
    open.title = "Open chat";
    open.setAttribute("aria-label", "Open chat");
    actions.push(open);
  }
  // As wide with one button as with two: the times stay in one column.
  const row = el("div", `calls-row${call.missed ? " missed" : ""}`, avatar, text, el("div", "calls-row-actions", ...actions));
  row.setAttribute("role", "listitem");
  return row;
}

function createView() {
  let filter = FILTERS[0];
  let calls = null;
  let problem = "";
  const join = button("calls-button", null, icon("link", 16), el("span", "calls-wide", "Join with an ID"));
  join.setAttribute("aria-label", "Join with an ID");
  join.addEventListener("click", openJoin);
  const meet = button("calls-button primary", null, icon("videocam", 16), "Meet now");
  meet.addEventListener("click", () => meetNow(meet));
  const pills = FILTERS.map((entry) => {
    const pill = button("calls-filter", null, entry.label);
    pill.addEventListener("click", () => {
      filter = entry;
      draw();
    });
    return pill;
  });
  const list = el("div", "calls-list");
  list.setAttribute("role", "list");
  list.setAttribute("aria-label", "History");
  const main = el(
    "main",
    "island calls-view",
    el("header", "calls-header", el("h1", "calls-title", "Calls"), join, meet),
    el("div", "calls-history-head", el("h2", "calls-history-title", "History"), el("div", "calls-filters", ...pills)),
    list,
  );

  function draw() {
    pills.forEach((pill, index) => pill.setAttribute("aria-pressed", String(FILTERS[index] === filter)));
    if (problem) return list.replaceChildren(el("div", "calls-empty", problem));
    if (calls === null) return list.replaceChildren(el("div", "calls-empty", "Loading…"));
    const shown = calls.filter(filter.admits);
    if (shown.length === 0) return list.replaceChildren(el("div", "calls-empty", filter.empty));
    list.replaceChildren(...shown.map((call) => guard(() => callRow(call), el("div"))));
  }

  let loading = null;
  async function load() {
    if (loading) return loading;
    loading = (async () => {
      try {
        calls = (await api("GET", "/api/calls")).calls || [];
        problem = "";
      } catch (error) {
        if (error.status !== 503) app.failed(error);
        problem = calls === null ? failText(error) : "";
      } finally {
        loading = null;
      }
      draw();
    })();
    return loading;
  }

  view = {
    main,
    opened: false,
    load,
    open() {
      view.opened = true;
      draw();
      load();
    },
    close() {
      view.opened = false;
    },
  };
  return view;
}

// Made once; a sign-in or a return from away loads the open view again.
let view = null;
const reload = () => view && view.opened && view.load();

rail.push({ id: "calls", order: 50, label: "Calls", icon: "call", activeIcon: "call_fill" });
views.push({ id: "calls", create: () => guard(createView, { main: el("main", "island calls-view", "Calls could not be shown."), open() {} }) });
live.push(
  { id: "calls-resync", type: "resync", handle: reload },
  { id: "calls-status", type: "status", handle: ({ data }) => data.teams_signed_in && reload() },
);
