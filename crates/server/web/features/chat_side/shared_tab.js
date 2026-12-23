// The Shared tab of a chat (views/shared_tab.rs, "In messages"): the files, links and pictures sent
// in it, newest first, in "This week" and "Earlier" (app_base::channel_files::group_of). A tap on
// the author and time goes to the message; a picture opens the viewer.
import { api } from "../../api.js";
import { el, icon } from "../../dom.js";
import { app } from "../../registry.js";
import { safeHref } from "../../spans.js";
import { listTime } from "../../time.js";
import { linkTo, pictureSrc } from "../message_content/card.js";
import { fileCard } from "../message_content/message_content.js";
import { openViewer } from "../message_content/viewer.js";
import { chatPath, guarded, loadInto, note } from "./shared.js";

// channel_files.rs WEEK_DAYS: today and the six days before are "This week".
const WEEK_DAYS = 6;
const DAY_MS = 86400000;
const FILTERS = [
  ["all", "All"],
  ["files", "Files"],
  ["links", "Links"],
  ["pictures", "Pictures"],
];
const GROUPS = ["This week", "Earlier"];
const EMPTY = "No files or links shared in this chat yet.";

const dayStart = (date) => new Date(date.getFullYear(), date.getMonth(), date.getDate());
export function groupOf(at, now = new Date()) {
  return Math.round((dayStart(now) - dayStart(new Date(at))) / DAY_MS) <= WEEK_DAYS ? GROUPS[0] : GROUPS[1];
}

const newestFirst = (a, b) => (a.at < b.at ? 1 : a.at > b.at ? -1 : 0);

function itemsOf(data) {
  const of = (type, list) => (Array.isArray(list) ? list : []).map((value) => ({ type, at: value.at || "", value }));
  return [...of("files", data.files), ...of("links", data.links), ...of("pictures", data.pictures)].sort(newestFirst);
}

// Author and time; a tap shows the message in the chat.
function meta({ value }) {
  const said = [value.author, listTime(value.at)].filter(Boolean).join(" · ");
  if (!value.message_id) return el("span", "chat-side-meta", said);
  const node = el("button", "chat-side-meta", said);
  node.type = "button";
  node.title = "Go to message";
  node.addEventListener("click", guarded(() => app.conversation.reveal(value.message_id)));
  return node;
}

function linkRow(item) {
  const href = safeHref(item.value.url);
  if (!href || !/^https?:/.test(href)) return null;
  const link = linkTo(
    href,
    "chat-side-link",
    el("span", "chat-side-link-badge", icon("link", 16)),
    el(
      "span",
      "chat-side-link-text",
      el("span", "chat-side-link-domain", new URL(href).hostname),
      el("span", "chat-side-link-url", href),
    ),
  );
  return el("div", "chat-side-item", link, meta(item));
}

function row(item) {
  if (item.type === "files") return el("div", "chat-side-item", fileCard(item.value), meta(item));
  return linkRow(item);
}

function tile(item) {
  const src = pictureSrc(item.value.src);
  if (!src) return null;
  const picture = el("img", "inline-image chat-side-picture");
  picture.src = src;
  picture.alt = "";
  picture.loading = "lazy";
  const open = el("button", "chat-side-picture-open", picture);
  open.type = "button";
  open.setAttribute("aria-label", "Open picture");
  open.addEventListener("click", guarded(() => openViewer(picture)));
  return el("figure", "chat-side-tile", open, meta(item));
}

function drawItems(items, filter) {
  const wanted = items.filter((item) => filter === "all" || item.type === filter);
  const groups = GROUPS.map((name) => {
    const inGroup = wanted.filter((item) => groupOf(item.at) === name);
    const rows = inGroup.filter((item) => item.type !== "pictures").map(row).filter(Boolean);
    const tiles = inGroup.filter((item) => item.type === "pictures").map(tile).filter(Boolean);
    if (rows.length + tiles.length === 0) return null;
    return el(
      "section",
      "chat-side-group",
      el("h3", "chat-side-group-title", name),
      ...rows,
      tiles.length > 0 ? el("div", "chat-side-pictures", ...tiles) : null,
    );
  }).filter(Boolean);
  return groups.length > 0 ? groups : el("p", "chat-side-empty", EMPTY);
}

export function sharedTab(chat) {
  let filter = "all";
  let items = null;
  let closed = false;
  // One gallery for the viewer: all pictures of the tab, in order.
  const body = el("div", "chat-side-shared-body");
  body.dataset.gallery = "";
  const pills = el("div", "chat-side-pills");
  pills.setAttribute("role", "group");
  pills.setAttribute("aria-label", "Show");

  function drawPills() {
    pills.replaceChildren(
      ...FILTERS.map(([id, label]) => {
        const pill = el("button", id === filter ? "chat-side-pill active" : "chat-side-pill", label);
        pill.type = "button";
        pill.setAttribute("aria-pressed", String(id === filter));
        pill.addEventListener(
          "click",
          guarded(() => {
            filter = id;
            drawPills();
            if (items) body.replaceChildren(...[drawItems(items, filter)].flat());
          }),
        );
        return pill;
      }),
    );
  }

  drawPills();
  loadInto(body, {
    load: () => api("GET", chatPath(chat.id, "/shared")),
    draw: (data) => {
      items = itemsOf(data || {});
      return drawItems(items, filter);
    },
    failed: "Could not load the shared files and links.",
    alive: () => !closed,
  });
  return {
    element: el("div", "chat-side-shared", pills, body),
    close() {
      closed = true;
      items = null;
    },
  };
}

export const tabProblem = () => ({ element: note("This tab could not be shown.") });
