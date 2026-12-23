// The activity feed (crates/app/src/views/activity_panel.rs) and the unread numbers: on the rail
// and on the app's icon. Showing the feed marks nothing: only a tap on a row, its dot or "Mark all
// as read" does. The notifications are in push_settings.js and /sw.js.
import { api, sendId } from "../../api.js";
import { face, forgetMissing } from "../../avatar.js";
import { el, icon, keyedChildren } from "../../dom.js";
import { app, guard, handlers, live, rail, views } from "../../registry.js";
import { clock, dayLabel, listTime, sameDay } from "../../time.js";
import { toast } from "../../ui.js";
import { unclear } from "./push_settings.js";

const AVATAR_SIZE = 32;
const RECAP_GLYPH_SIZE = 20;
const MARKER_GLYPH_SIZE = 10;
// As app.js: several updates arrive per change.
const DEBOUNCE_MS = 300;
const MARKERS = {
  reply: "reply",
  reaction: "favorite",
  missed_call: "call_missed",
  call: "call",
  posted: "chat_bubble",
  team: "group",
  app: "desktop_windows",
};
// Id, label, what it says without rows, and the rows it keeps. The first three always show.
const PRIMARY = 3;
const FILTERS = [
  ["all", "All", "No activity yet", () => true],
  ["mentions", "@Mentions", "No mentions", (item) => item.kind === "mention"],
  ["unread", "Unread", "Nothing unread", (item, unread) => unread],
  ["replies", "Replies", "No replies", (item) => item.kind === "reply"],
  ["reactions", "Reactions", "No reactions", (item) => item.kind === "reaction"],
  ["missed_calls", "Missed calls", "No missed calls", (item) => item.kind === "missed_call"],
];

const encode = encodeURIComponent;

let feed = null;
let unreadCount = 0;
let badgeAsked = 0;

function debounced(run) {
  let timer = null;
  return () => {
    clearTimeout(timer);
    timer = setTimeout(run, DEBOUNCE_MS);
  };
}

const askBadge = debounced(async () => {
  const mine = ++badgeAsked;
  try {
    const { activity, total } = await api("GET", "/api/activity/badge");
    if (mine !== badgeAsked) return;
    unreadCount = activity;
    app.drawRail();
    // Refused without permission to notify: the icon then has no number.
    if (total > 0) navigator.setAppBadge?.(total).catch(() => {});
    else navigator.clearAppBadge?.().catch(() => {});
  } catch (error) {
    app.failed(error);
  }
});

const refreshFeed = debounced(() => feed?.showing() && feed.load());
const redrawFaces = debounced(() => {
  forgetMissing();
  feed?.redraw();
});

function dated(date) {
  const day = handlers.date
    ? handlers.date(date, "short")
    : date.toLocaleDateString("en", { month: "short", day: "numeric" });
  return `${day}, ${clock(date)}`;
}

// "Nov 5, 09:00 - 10:00", with the second day when it is another one.
function eventLine(event) {
  if (!event) return null;
  const [start, end] = [new Date(event.start), new Date(event.end)];
  return `${dated(start)} - ${sameDay(start, end) ? clock(end) : dated(end)}`;
}

function dayGroup(iso) {
  const label = dayLabel(new Date(iso));
  return label === "Today" || label === "Yesterday" ? label : "Earlier";
}

function marker(item) {
  const node = el("span", `activity-push-marker ${item.kind}`);
  if (item.kind === "mention") node.append("@");
  else if (item.kind === "reaction" && item.glyph) node.append(item.glyph);
  else node.append(icon(MARKERS[item.kind] || "notifications", MARKER_GLYPH_SIZE));
  return node;
}

function picture(item) {
  const shown = item.recap
    ? el("span", "activity-push-recap", icon("recap", RECAP_GLYPH_SIZE))
    : face(item.actor.id, item.actor.name, AVATAR_SIZE);
  return el("span", "activity-push-picture", shown, marker(item));
}

// An address of this app, a page for a new tab, or nothing to open.
function opener(item, ...children) {
  if (item.href?.startsWith("#/")) {
    const link = el("a", "activity-push-open", ...children);
    link.href = item.href;
    return link;
  }
  if (item.link?.startsWith("https://")) {
    const link = el("a", "activity-push-open", ...children);
    link.href = item.link;
    link.target = "_blank";
    link.rel = "noopener noreferrer";
    return link;
  }
  const button = el("button", "activity-push-open", ...children);
  button.type = "button";
  return button;
}

function createFeed() {
  // `null` until the server answered.
  let items = null;
  let problem = false;
  let loading = false;
  let asked = 0;
  let filter = "all";
  let moreOpen = false;
  // Being marked: shown as read, and unread again when that did not work.
  const marking = new Set();

  const markAll = el("button", "activity-push-all", "Mark all as read");
  markAll.type = "button";
  markAll.addEventListener("click", () =>
    mark(items.map(({ id }) => id), () => api("POST", "/api/activity/read", { id: sendId() })),
  );
  const gear = el("a", "header-action activity-push-gear", icon("settings", 16));
  gear.href = "#/settings";
  gear.title = "Settings";
  gear.setAttribute("aria-label", "Settings");
  const pills = el("div", "filter-pills activity-push-pills");
  const rows = el("div", "chat-list");
  const pillItems = keyedChildren(pills);
  const rowItems = keyedChildren(rows);
  const list = el(
    "aside",
    "island sidebar activity-push",
    el("div", "page-header", el("h1", "page-title", "Activity"), markAll, gear),
    pills,
    rows,
  );

  const isUnread = (item) => !item.read && !marking.has(item.id);
  const showing = () => list.isConnected && !list.hidden;

  async function load() {
    const mine = ++asked;
    loading = true;
    try {
      const answer = await api("GET", "/api/activity");
      if (mine !== asked) return;
      items = answer.items;
    } catch (error) {
      app.failed(error);
      if (mine !== asked) return;
      problem = true;
    }
    loading = false;
    draw();
  }

  async function mark(ids, send) {
    const mine = ids.filter((id) => items.some((item) => item.id === id && isUnread(item)));
    if (mine.length === 0) return;
    for (const id of mine) marking.add(id);
    draw();
    let again = false;
    try {
      await send();
      for (const item of items) if (mine.includes(item.id)) item.read = true;
      // Asked before the write, that answer would say unread again.
      again = loading;
    } catch (error) {
      app.failed(error);
      toast(unclear(error) ? "Maybe not marked as read" : "Not marked as read");
      again = true;
    }
    for (const id of mine) marking.delete(id);
    draw();
    if (again && showing()) load();
    askBadge();
  }

  const markOne = (id) => mark([id], () => api("POST", `/api/activity/${encode(id)}/read`));

  function row(item, time, when) {
    const open = opener(
      item,
      picture(item),
      el(
        "span",
        "activity-push-lines",
        el("span", "activity-push-headline", item.headline),
        item.detail ? el("span", "activity-push-detail", item.detail) : null,
        when ? el("span", "activity-push-extra", when) : null,
        item.location ? el("span", "activity-push-extra", item.location) : null,
      ),
      el("span", "activity-push-time", time),
    );
    open.addEventListener("click", () => markOne(item.id));
    const button = el("button", "activity-push-mark", el("span", "unread-dot"), icon("check", 12));
    button.type = "button";
    button.title = "Mark as read";
    button.setAttribute("aria-label", "Mark as read");
    button.addEventListener("click", () => markOne(item.id));
    return el("div", "activity-push-row", open, button);
  }

  function pill(id, label, active) {
    const button = el("button", active ? "filter-pill active" : "filter-pill", label);
    button.type = "button";
    button.setAttribute("aria-pressed", String(active));
    button.addEventListener("click", () => {
      filter = id;
      draw();
    });
    return button;
  }

  function morePill() {
    const label = moreOpen ? "Fewer filters" : "More filters";
    const button = el(
      "button",
      "filter-pill activity-push-more",
      icon(moreOpen ? "keyboard_arrow_up" : "keyboard_arrow_down", 16),
    );
    button.type = "button";
    button.title = label;
    button.setAttribute("aria-label", label);
    button.setAttribute("aria-expanded", String(moreOpen));
    button.addEventListener("click", () => {
      moreOpen = !moreOpen;
      draw();
      pillItems.node("more").focus();
    });
    return button;
  }

  function drawPills() {
    const overflowActive = FILTERS.findIndex(([id]) => id === filter) >= PRIMARY;
    const drawn = FILTERS.slice(0, moreOpen || overflowActive ? undefined : PRIMARY).map(([id, label]) => {
      const active = id === filter;
      return { id, shown: active, build: () => pill(id, label, active) };
    });
    if (!overflowActive) drawn.push({ id: "more", shown: moreOpen, build: morePill });
    pillItems.draw(drawn);
  }

  function draw() {
    drawPills();
    markAll.disabled = marking.size > 0 || !(items || []).some(isUnread);
    const [, , empty, keeps] = FILTERS.find(([id]) => id === filter);
    const kept = (items || []).filter((item) => keeps(item, isUnread(item)));
    const drawn = [];
    let day = null;
    for (const item of kept) {
      const group = dayGroup(item.at);
      if (group !== day) {
        day = group;
        drawn.push({ id: `day ${group}`, shown: null, build: () => el("h2", "activity-push-day", group) });
      }
      const [time, when] = [listTime(item.at), eventLine(item.event)];
      // Read or not is set below: a row built again would lose the focus and the tap on it.
      const looks = { ...item, read: null };
      drawn.push({ id: `row ${item.id}`, shown: [looks, time, when], build: () => row(item, time, when) });
    }
    if (kept.length === 0 && (items || problem)) {
      const text = items ? empty : "Could not load your activity.";
      drawn.push({ id: "empty", shown: text, build: () => el("p", "activity-push-empty", text) });
    }
    rowItems.draw(drawn);
    for (const item of kept) {
      const node = rowItems.node(`row ${item.id}`);
      const [open, button] = node.children;
      const unread = isUnread(item);
      if (!unread && button === document.activeElement) open.focus();
      node.classList.toggle("unread", unread);
      button.hidden = !unread;
    }
  }

  draw();
  return {
    list,
    load,
    showing,
    redraw() {
      rowItems.forget();
      draw();
    },
  };
}

// `#/activity/channel/<id>/<root>`: a post, once there is a view for channels.
function channelHref([kind, id, root]) {
  if (kind !== "channel" || !id) return "#/activity";
  if (!views.some((view) => view.id === "teams")) return "#/";
  return root ? `#/teams/${encode(id)}/post/${encode(root)}` : `#/teams/${encode(id)}`;
}

function createView() {
  feed = createFeed();
  return {
    list: feed.list,
    main: el("main", "island activity-push-rest", el("p", null, "Select an activity to open it")),
    open: (parts) =>
      guard(() => {
        // Replaced, or going back would lead here again.
        if (parts.length > 0) location.replace(channelHref(parts));
        else feed.load();
      }),
  };
}

views.push({ id: "activity", create: () => guard(createView, { open() {} }) });
rail.push({
  id: "activity",
  order: 10,
  label: "Activity",
  icon: "notifications",
  activeIcon: "notifications_fill",
  badge: () => unreadCount,
});
live.push(
  // Also told once at the start, when the page is up.
  { id: "activity-status", type: "status", handle: askBadge },
  { id: "activity-changed", type: "changed", handle: askBadge },
  ...["activity", "resync"].map((type) => ({
    id: `activity-${type}`,
    type,
    handle() {
      askBadge();
      refreshFeed();
    },
  })),
  { id: "activity-photos", type: "photos", handle: redrawFaces },
);
