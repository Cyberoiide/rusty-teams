// The chat list island (crates/app/src/views/sidebar.rs): "Chat" header, Unread / Chats filter
// pills, collapsible sections, one row per chat.
import { chatAvatar } from "./avatar.js";
import { chatHref, el, icon, keyedChildren } from "./dom.js";
import { chatMenu, handlers, shown, sidebarSections } from "./registry.js";
import { listTime } from "./time.js";
import { menu, onLongPress } from "./ui.js";

const COLLAPSED_KEY = "rt.collapsed-sections";
const AVATAR_SIZE = 36;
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

function openMenu(chat, anchor) {
  const items = shown(chatMenu, chat);
  if (items.length === 0) return;
  menu(
    anchor,
    items.map((item) => ({
      label: typeof item.label === "function" ? item.label(chat) : item.label,
      icon: item.icon,
      danger: item.danger,
      run: () => item.run(chat, anchor),
    })),
  );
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
  if (chatMenu.length > 0) {
    onLongPress(node, (point) => openMenu(chat, point));
    node.addEventListener("contextmenu", (event) => {
      if (event.pointerType === "touch") return;
      event.preventDefault();
      openMenu(chat, { x: event.clientX, y: event.clientY });
    });
  }
  return node;
}

// `ownAvatar` is that of the signed-in user, or `null`; the phone layout shows it in the header,
// where the title bar was.
export function createSidebar(ownAvatar) {
  const collapsed = loadCollapsed();
  let filter = null;
  let last = { sections: [], openId: null };

  const pills = el("div", "filter-pills");
  const notice = el("div", "sidebar-notice");
  notice.hidden = true;
  const list = el("div", "chat-list");
  const pillItems = keyedChildren(pills);
  const listItems = keyedChildren(list);
  const element = el(
    "aside",
    "island sidebar",
    el(
      "div",
      "page-header",
      ownAvatar,
      el("h1", "page-title", "Chat"),
    ),
    el("div", "filter-bar", pills),
    notice,
    ...shown(sidebarSections).map((section) => section.create()),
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
      unreadChats > 0 ? el("span", "count-badge", String(unreadChats)) : null,
    );
    header.type = "button";
    header.setAttribute("aria-expanded", String(!isCollapsed));
    header.addEventListener("click", () => toggle(section.id));
    return header;
  }

  function draw() {
    const { sections, openId } = last;
    const keep = filter ? FILTERS.find(([id]) => id === filter)[2] : () => true;
    pillItems.draw(
      FILTERS.map(([id, label]) => {
        const active = filter === id;
        return { id, shown: active, build: () => filterPill(id, label, active) };
      }),
    );
    const items = [];
    for (const section of sections) {
      const chats = section.chats.filter(keep);
      if (filter && chats.length === 0) continue;
      const isCollapsed = collapsed.has(section.id);
      const unreadChats = isCollapsed ? chats.filter((chat) => chat.unread).length : 0;
      items.push({
        id: `section ${section.id}`,
        shown: [section.title, isCollapsed, unreadChats],
        build: () => sectionHeader(section, isCollapsed, unreadChats),
      });
      if (isCollapsed) continue;
      if (chats.length === 0) {
        items.push({ id: `empty ${section.id}`, shown: null, build: () => el("div", "section-hint", "Empty.") });
      }
      for (const chat of chats) {
        const selected = chat.id === openId;
        items.push({
          id: `chat ${chat.id}`,
          shown: [chat, selected, listTime(chat.at)],
          build: () => row(chat, selected),
        });
      }
    }
    listItems.draw(items);
  }

  function filterPill(id, label, active) {
    const pill = el("button", active ? "filter-pill active" : "filter-pill", label);
    pill.type = "button";
    pill.setAttribute("aria-pressed", String(active));
    pill.addEventListener("click", () => {
      filter = active ? null : id;
      draw();
    });
    return pill;
  }

  return {
    element,
    // New photos: the faces are drawn again.
    redraw() {
      listItems.forget();
      draw();
    },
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
      notice.hidden = false;
      if (handlers.signIn) {
        const button = el("button", "notice-action", "Sign in to Teams");
        button.type = "button";
        button.addEventListener("click", () => handlers.signIn());
        notice.replaceChildren(button);
        return;
      }
      const link = el("a", null, "/signin");
      link.href = "/signin";
      notice.replaceChildren("Sign in to Teams at ", link);
    },
    markRead(chatId) {
      for (const section of last.sections) {
        for (const chat of section.chats) if (chat.id === chatId) chat.unread = false;
      }
      draw();
    },
    chats: () => last.sections.flatMap((section) => section.chats),
    chat(chatId) {
      for (const section of last.sections) {
        const found = section.chats.find((chat) => chat.id === chatId);
        if (found) return found;
      }
      return null;
    },
  };
}
