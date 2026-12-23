// The chat list island (crates/app/src/views/sidebar.rs): "Chat" header with New chat, Unread /
// Chats / Meeting chats filter pills, collapsible sections, one row per chat, older chats at the
// end. The menus and dialogs are in features/chat_list/.
import { api } from "./api.js";
import { chatAvatar } from "./avatar.js";
import { chatHref, el, icon, keyedChildren } from "./dom.js";
import { sectionMenu } from "./features/chat_list/menu.js";
import { newChat } from "./features/chat_list/people.js";
import { setSections } from "./features/chat_list/shared.js";
import { app, chatMenu, guard, handlers, rail, shown, sidebarSections } from "./registry.js";
import { listTime } from "./time.js";
import { menu, onLongPress } from "./ui.js";

const COLLAPSED_KEY = "rt.collapsed-sections";
const AVATAR_SIZE = 36;
const FILTERS = [
  ["unread", "Unread", (chat) => chat.unread],
  ["chats", "Chats", (chat) => (chat.kind || "").toLowerCase() !== "meeting"],
  ["meetings", "Meeting chats", (chat) => (chat.kind || "").toLowerCase() === "meeting"],
];
const IMPORTANCE = { high: "priority_high", urgent: "notification_important_fill" };
const IMPORTANCE_SIZE = 16;
// BADGE_CAP of format.rs.
const BADGE_CAP = 99;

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

const of = (value, chat) => (typeof value === "function" ? value(chat) : value);

function openMenu(chat, anchor) {
  const items = shown(chatMenu, chat);
  if (items.length === 0) return;
  menu(
    anchor,
    items.map((item) => ({
      label: guard(() => of(item.label, chat), ""),
      icon: guard(() => of(item.icon, chat)),
      danger: item.danger,
      run: () => guard(() => item.run(chat, anchor)),
    })),
  );
}

function moreButton(chat) {
  const button = el("button", "chat-list-more", icon("more_horiz", 16));
  button.type = "button";
  button.title = "More options";
  button.setAttribute("aria-label", "More options");
  button.addEventListener("click", () => openMenu(chat, button));
  return button;
}

// widgets.rs unread_marker: how many are unread, or a dot when that is not known.
function unreadMarker({ unread, unread_count: count, muted }) {
  if (!unread) return null;
  const kind = count ? "count-badge" : "unread-dot";
  return el("span", muted ? `${kind} muted` : kind, count ? (count > BADGE_CAP ? `${BADGE_CAP}+` : String(count)) : null);
}

function row(chat, selected) {
  const unread = chat.unread;
  const name = el("span", "chat-name", chat.title || "");
  const time = el("span", "chat-time", listTime(chat.at));
  const preview = el("span", "chat-preview", previewText(chat));
  const important = unread && IMPORTANCE[chat.importance];
  const node = el(
    "a",
    chat.partner ? "chat-row one-on-one" : "chat-row",
    chatAvatar(chat, AVATAR_SIZE),
    el(
      "span",
      "chat-lines",
      el("span", "chat-title-line", name, time),
      el(
        "span",
        "chat-preview-line",
        preview,
        important ? el("span", "chat-list-importance", icon(important, IMPORTANCE_SIZE)) : null,
        unreadMarker(chat),
      ),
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
  // Beside the link, not in it: a button inside a link is not valid, and a tap on it may open the
  // chat.
  return chatMenu.length > 0 ? el("div", "chat-list-row", node, moreButton(chat)) : node;
}

function headerButton(glyph, label, run, className = "chat-list-header-button") {
  const button = el("button", className, icon(glyph, 16));
  button.type = "button";
  button.title = label;
  button.setAttribute("aria-label", label);
  button.addEventListener("click", () => guard(run));
  return button;
}

// `ownAvatar` is that of the signed-in user, or `null`; the phone layout shows it in the header,
// where the title bar was.
export function createSidebar(ownAvatar) {
  const collapsed = loadCollapsed();
  let filter = null;
  let last = { sections: [], openId: null };
  let badge = 0;
  let loadingOlder = false;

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
      handlers.openSearch
        ? headerButton("search", "Search", () => handlers.openSearch(), "chat-list-header-button chat-list-phone")
        : null,
      headerButton("edit", "New chat", () => newChat()),
    ),
    el("div", "filter-bar", pills),
    notice,
    ...shown(sidebarSections).map((section) => guard(() => section.create())),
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
    if (section.kind === "folder") {
      const open = (point) => sectionMenu(section, point);
      onLongPress(header, open);
      header.addEventListener("contextmenu", (event) => {
        if (event.pointerType === "touch") return;
        event.preventDefault();
        open({ x: event.clientX, y: event.clientY });
      });
    }
    return header;
  }

  // At the end of the list while Teams has older chats: in view, it loads them.
  function olderChats() {
    const node = el("div", "chat-list-older", "Loading older chats");
    const watch = new IntersectionObserver(
      async ([entry]) => {
        if (!entry.isIntersecting || loadingOlder) return;
        loadingOlder = true;
        try {
          const { loaded, more } = await api("GET", "/api/chats/older");
          app.refreshList();
          // Still in view: observing again tells so, and the next ones load.
          if (more && loaded > 0) {
            watch.unobserve(node);
            watch.observe(node);
          }
        } catch (error) {
          app.failed(error);
        } finally {
          loadingOlder = false;
        }
      },
      { root: list },
    );
    watch.observe(node);
    return node;
  }

  // The rail's Chat badge: unread chats that are not muted.
  function drawBadge(sections) {
    const count = sections.flatMap((section) => section.chats).filter((chat) => chat.unread && !chat.muted).length;
    const entry = rail.find(({ id }) => id === "chat");
    if (count === badge || !entry) return;
    badge = count;
    entry.badge = () => badge;
    app.drawRail();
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
        shown: [section.title, section.kind, isCollapsed, unreadChats],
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
    // Older chats land in that section: folded, nobody is waiting for them. Nor under a filter, whose
    // few rows would leave this line in view until every chat there is had loaded.
    if (filter === null && sections.some((section) => section.more && !collapsed.has(section.id))) items.push({ id: "older", shown: null, build: olderChats });
    listItems.draw(items);
    drawBadge(sections);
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
      setSections(sections);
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
