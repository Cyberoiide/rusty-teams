// Quick views above the chat list (views/sidebar.rs quick_views_section, quick_view_pane.rs):
// Mentions, Drafts, Saved. Each lists its items in a dialog; a tap opens the message, as any link
// to it does. Listing marks nothing read.
import { api } from "../../api.js";
import { chatAvatar, face } from "../../avatar.js";
import { chatHref, el, icon } from "../../dom.js";
import { app, sidebarSections } from "../../registry.js";
import { listTime } from "../../time.js";
import { dialog } from "../../ui.js";
import { guarded } from "./shared.js";

const COLLAPSED_KEY = "rt.quick-views-collapsed";
const DRAFTS_KEY = "rt.drafts";
const GLYPH = 18;
const FACE = 32;

// The items of a view of the server, and how many it left out.
async function fromServer(id) {
  const answer = await api("GET", `/api/${id}`);
  return [answer[id].map(serverItem), answer.left_out];
}

const serverItem = (item) => ({
  avatar: face(item.author_id, item.author || "Unknown", FACE),
  author: item.author || "Unknown",
  place: item.place,
  at: item.at,
  preview: item.preview,
  href: chatHref(item.chat_id, item.message_id),
});

// The drafts composer.js keeps on this device, of the chats in the list.
function drafts() {
  let kept = [];
  try {
    kept = JSON.parse(localStorage.getItem(DRAFTS_KEY) || "{}").drafts || [];
  } catch {
    // Private mode or a broken value: no drafts to show.
  }
  return kept
    .map(([chatId, text]) => [app.chat(chatId), text])
    .filter(([chat]) => chat)
    .map(([chat, text]) => ({ avatar: chatAvatar(chat, FACE), author: chat.title || "", place: "Draft", preview: text, href: chatHref(chat.id) }));
}

const VIEWS = [
  {
    id: "mentions",
    label: "Mentions",
    glyph: "alternate_email",
    empty: "No mentions yet. When someone @mentions you, it shows up here.",
    load: () => fromServer("mentions"),
  },
  {
    id: "drafts",
    label: "Drafts",
    glyph: "edit_note",
    empty: "No drafts. Messages you start and do not send show up here.",
    load: async () => [drafts(), 0],
  },
  {
    id: "saved",
    label: "Saved",
    glyph: "bookmark",
    empty: "No saved messages. Use Save message in the ... menu of a message.",
    load: () => fromServer("saved"),
  },
];

function itemLine(item) {
  const line = el(
    "a",
    "chat-list-quick-item",
    item.avatar,
    el(
      "span",
      "chat-list-person-lines",
      el(
        "span",
        "chat-list-message-head",
        el("span", "chat-list-person-name", item.author),
        el("span", "chat-list-person-detail", item.place || ""),
        el("span", "chat-list-time", listTime(item.at)),
      ),
      el("span", "chat-list-quick-preview", item.preview || ""),
    ),
  );
  // Opening the chat closes the dialog (app.js closes what is over the page).
  line.href = item.href;
  return line;
}

async function openView(view) {
  const list = el("div", "chat-list-people chat-list-quick-list");
  dialog({ title: view.label, body: list });
  try {
    const [items, leftOut] = await view.load();
    const lines = items.map(itemLine);
    if (leftOut > 0) lines.push(el("p", "chat-list-left-out", `${leftOut} more in channels or older chats`));
    list.replaceChildren(...(lines.length ? lines : [el("p", "chat-list-empty", view.empty)]));
  } catch (error) {
    app.failed(error);
    list.replaceChildren(el("p", "chat-list-empty", "That did not work. Try again."));
  }
}

function quickViews() {
  let collapsed = false;
  try {
    collapsed = localStorage.getItem(COLLAPSED_KEY) === "1";
  } catch {
    // Private mode: open.
  }
  const node = el("div", "chat-list-quick");

  function viewButton(view, className, ...label) {
    const button = el("button", className, icon(view.glyph, GLYPH), ...label);
    button.type = "button";
    button.title = view.label;
    button.setAttribute("aria-label", view.label);
    button.addEventListener("click", (event) => {
      event.stopPropagation();
      openView(view);
    });
    return button;
  }

  function draw() {
    const header = el(
      "button",
      "section-header",
      icon(collapsed ? "keyboard_arrow_right" : "keyboard_arrow_down", 16),
      el("span", "section-title", "Quick views"),
      ...(collapsed ? VIEWS.map((view) => viewButton(view, "chat-list-quick-icon")) : []),
    );
    header.type = "button";
    header.setAttribute("aria-expanded", String(!collapsed));
    header.addEventListener("click", () => {
      collapsed = !collapsed;
      try {
        localStorage.setItem(COLLAPSED_KEY, collapsed ? "1" : "0");
      } catch {
        // Private mode: it folds for this visit.
      }
      draw();
    });
    const rows = collapsed ? [] : VIEWS.map((view) => viewButton(view, "chat-list-quick-row", el("span", null, view.label)));
    node.replaceChildren(header, ...rows);
  }

  draw();
  return node;
}

sidebarSections.push({ id: "chat-list-quick", create: guarded(quickViews) });
