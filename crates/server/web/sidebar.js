// The chat list island (crates/app/src/views/sidebar.rs): "Chat" header, Unread / Chats filter
// pills, collapsible sections, one row per chat.
import { chatAvatar, face } from "./avatar.js";
import { chatHref, el, icon } from "./dom.js";
import { listTime } from "./time.js";

const COLLAPSED_KEY = "rt.collapsed-sections";
const AVATAR_SIZE = 36;
const OWN_AVATAR_SIZE = 32;
const FILTERS = [
  ["unread", "Unread", (chat) => chat.unread],
  ["chats", "Chats", (chat) => (chat.kind || "").toLowerCase() !== "meeting"],
];

function loadCollapsed() {
  try {
    return new Set(JSON.parse(localStorage.getItem(COLLAPSED_KEY) || "[]"));
  } catch {
    return new Set();
  }
}

function previewText(chat) {
  if (!chat.preview) return "";
  if (chat.own_preview) return `You: ${chat.preview}`;
  if (chat.preview_sender) return `${chat.preview_sender}: ${chat.preview}`;
  return chat.preview;
}

function row(chat, selected) {
  const unread = chat.unread;
  const name = el("span", "chat-name", chat.title || "");
  const time = el("span", "chat-time", listTime(chat.at));
  const preview = el("span", "chat-preview", previewText(chat));
  const marker = unread ? el("span", chat.muted ? "unread-dot muted" : "unread-dot") : null;
  const node = el(
    "a",
    "chat-row",
    chatAvatar(chat, AVATAR_SIZE),
    el(
      "span",
      "chat-lines",
      el("span", "chat-title-line", name, time),
      el("span", "chat-preview-line", preview, marker),
    ),
  );
  node.href = chatHref(chat.id);
  node.classList.toggle("selected", selected);
  node.classList.toggle("unread", unread);
  if (selected) node.setAttribute("aria-current", "page");
  return node;
}

// `me` is the signed-in user; the phone layout shows them in the header, where the title bar was.
export function createSidebar(me) {
  const collapsed = loadCollapsed();
  let filter = null;
  let last = { sections: [], openId: null };

  const pills = el("div", "filter-pills");
  const notice = el("div", "sidebar-notice");
  notice.hidden = true;
  const list = el("div", "chat-list");
  const element = el(
    "aside",
    "island sidebar",
    el(
      "div",
      "page-header",
      me ? el("span", "own-avatar", face(me.id, me.name, OWN_AVATAR_SIZE)) : null,
      el("h1", "page-title", "Chat"),
    ),
    el("div", "filter-bar", pills),
    notice,
    list,
  );

  function toggle(id) {
    if (collapsed.has(id)) collapsed.delete(id);
    else collapsed.add(id);
    try {
      localStorage.setItem(COLLAPSED_KEY, JSON.stringify([...collapsed]));
    } catch {
      // Private mode: the sections still fold for this visit.
    }
    draw();
  }

  function sectionHeader(section, isCollapsed, unreadChats) {
    const header = el(
      "button",
      "section-header",
      icon(isCollapsed ? "keyboard_arrow_right" : "keyboard_arrow_down", 16),
      el("span", "section-title", section.title || ""),
      isCollapsed && unreadChats > 0 ? el("span", "count-badge", String(unreadChats)) : null,
    );
    header.type = "button";
    header.setAttribute("aria-expanded", String(!isCollapsed));
    header.addEventListener("click", () => toggle(section.id));
    return header;
  }

  function draw() {
    const { sections, openId } = last;
    const keep = filter ? FILTERS.find(([id]) => id === filter)[2] : () => true;
    pills.replaceChildren(
      ...FILTERS.map(([id, label]) => {
        const pill = el("button", "filter-pill", label);
        pill.type = "button";
        pill.classList.toggle("active", filter === id);
        pill.setAttribute("aria-pressed", String(filter === id));
        pill.addEventListener("click", () => {
          filter = filter === id ? null : id;
          draw();
        });
        return pill;
      }),
    );
    const nodes = [];
    for (const section of sections) {
      const chats = section.chats.filter(keep);
      if (filter && chats.length === 0) continue;
      const isCollapsed = collapsed.has(section.id);
      const unreadChats = chats.filter((chat) => chat.unread).length;
      nodes.push(sectionHeader(section, isCollapsed, unreadChats));
      if (isCollapsed) continue;
      if (chats.length === 0) nodes.push(el("div", "section-hint", "Empty."));
      for (const chat of chats) nodes.push(row(chat, chat.id === openId));
    }
    list.replaceChildren(...nodes);
  }

  return {
    element,
    redraw: draw,
    render(sections, openId) {
      last = { ...last, sections, openId };
      draw();
    },
    select(openId) {
      last = { ...last, openId };
      draw();
    },
    // Teams is not signed in: say where to sign in, above whatever the store still holds.
    signedIn(yes) {
      if (yes) {
        notice.replaceChildren();
        notice.hidden = true;
        return;
      }
      const link = el("a", null, "/signin");
      link.href = "/signin";
      notice.replaceChildren("Sign in to Teams at ", link);
      notice.hidden = false;
    },
    markRead(chatId) {
      for (const section of last.sections) {
        for (const chat of section.chats) if (chat.id === chatId) chat.unread = false;
      }
      draw();
    },
    chat(chatId) {
      for (const section of last.sections) {
        const found = section.chats.find((chat) => chat.id === chatId);
        if (found) return found;
      }
      return null;
    },
  };
}
