// The open chat (crates/app/src/views/conversation.rs and message_row.rs): header with the
// "Chat" tab, the message timeline, the composer.
import { api } from "./api.js";
import { chatAvatar, face } from "./avatar.js";
import { el, icon } from "./dom.js";
import { renderSpans } from "./spans.js";
import { clock, dayLabel, sameDay } from "./time.js";

const PAGE = 50;
const AVATAR_SIZE = 28;
const HEADER_AVATAR_SIZE = 36;
const CORNER = 14;
const CORNER_SERIES = 4;
const SERIES_GAP_MS = 5 * 60 * 1000;
const SERIES_START_GAP = 8;
const SERIES_GAP = 2;
// Older messages load once the top is this close.
const OLDER_THRESHOLD = 300;
const BOTTOM_SLACK = 8;
const IMAGE_MAX_WIDTH = 360;
const IMAGE_MAX_HEIGHT = 300;
const IMAGE_MIN_SIDE = 48;
const IMAGE_FALLBACK = [240, 160];

const encode = encodeURIComponent;

function joins(a, b) {
  if (!a || !b || a.system || b.system) return false;
  const gap = new Date(b.at) - new Date(a.at);
  return (
    a.sender_id === b.sender_id &&
    a.own === b.own &&
    sameDay(new Date(a.at), new Date(b.at)) &&
    gap >= 0 &&
    gap < SERIES_GAP_MS
  );
}

// rows::bubble_corners: the corner on the sender's side tightens inside a series.
function corners(own, hasPrev, hasNext) {
  const joined = (yes) => (yes ? CORNER_SERIES : CORNER);
  return own
    ? [CORNER, joined(hasPrev), joined(hasNext), CORNER]
    : [joined(hasPrev), CORNER, CORNER, joined(hasNext)];
}

function metaParts(message) {
  return [message.edited ? el("span", null, "Edited") : null, el("span", null, clock(new Date(message.at)))];
}

// attachments::fit_image: within 360 x 300, never upscaled; 240 x 160 without a known size.
function fitImage(width, height) {
  if (!(width > 0 && height > 0)) return IMAGE_FALLBACK;
  const scale = Math.min(IMAGE_MAX_WIDTH / width, IMAGE_MAX_HEIGHT / height, 1);
  return [Math.round(Math.max(width * scale, IMAGE_MIN_SIDE)), Math.round(Math.max(height * scale, IMAGE_MIN_SIDE))];
}

function sizeImages(body, message) {
  const images = message.images || [];
  for (const image of body.querySelectorAll("img.inline-image")) {
    const found = images.find((entry) => image.src.endsWith(`/${encode(entry.id)}`));
    const [width, height] = fitImage(found && found.width, found && found.height);
    // Width and ratio, not height: a narrow phone bubble shrinks the picture, it does not crop it.
    image.style.width = `${width}px`;
    image.style.aspectRatio = `${width} / ${height}`;
    if (found && found.alt) image.alt = found.alt;
  }
}

export function createConversation({ chatRow, composer, onRead, onError }) {
  let chatId = null;
  let messages = [];
  let more = false;
  let generation = 0;
  // The generation (open chat) whose older page is in flight: a late answer for another chat
  // neither blocks nor frees this one.
  let loadingOlder = null;
  let refreshing = false;
  let again = false;
  let pinned = true;
  let lastRead = null;

  const header = el("header", "conv-header");
  const runway = el("div", "runway");
  const timeline = el("div", "timeline", runway);
  const element = el("main", "island conversation empty", header, el("div", "header-divider"), timeline, composer.element);

  const atBottom = () => timeline.scrollHeight - timeline.scrollTop - timeline.clientHeight < BOTTOM_SLACK;
  function toBottom() {
    timeline.scrollTop = timeline.scrollHeight;
    pinned = true;
  }

  timeline.addEventListener("scroll", () => {
    pinned = atBottom();
    if (timeline.scrollTop < OLDER_THRESHOLD) loadOlder();
  });
  // Pictures and a growing composer change heights: stay at the newest message if there.
  runway.addEventListener("load", () => pinned && toBottom(), true);
  new ResizeObserver(() => pinned && toBottom()).observe(timeline);

  const messagesPath = (id, before) =>
    `/api/chats/${encode(id)}/messages?limit=${PAGE}${before ? `&before=${encode(before)}` : ""}`;

  function drawHeader() {
    if (chatId === null) {
      header.replaceChildren();
      return;
    }
    const chat = chatRow(chatId);
    const title = chat ? chat.title || "" : "";
    const tab = el("button", "tab active", "Chat");
    tab.type = "button";
    tab.setAttribute("aria-current", "page");
    // Shown only in the phone layout, where the list and the chat take turns on the screen.
    const back = el("a", "back-link", icon("arrow_back", 24));
    back.href = "#/";
    back.setAttribute("aria-label", "Back to chats");
    header.replaceChildren(
      back,
      chat ? chatAvatar(chat, HEADER_AVATAR_SIZE) : face(null, title, HEADER_AVATAR_SIZE),
      el("div", "title-column", el("div", "conv-title", title)),
      el("nav", "tabs", tab),
    );
  }

  async function react(message, reaction) {
    const path = `/api/chats/${encode(chatId)}/messages/${encode(message.id)}/reactions/${encode(reaction.emoji)}`;
    try {
      await api(reaction.mine ? "DELETE" : "PUT", path);
      refresh();
    } catch (error) {
      onError(error);
    }
  }

  function reactions(message) {
    const line = el("div", "reactions");
    for (const reaction of message.reactions) {
      const pill = el(
        "button",
        reaction.mine ? "reaction mine" : "reaction",
        el("span", "reaction-emoji", reaction.emoji),
        el("span", "reaction-count", String(reaction.count)),
      );
      pill.type = "button";
      pill.setAttribute("aria-pressed", String(reaction.mine));
      pill.addEventListener("click", () => react(message, reaction));
      line.append(pill);
    }
    return line;
  }

  function bubble(message, own, hasPrev, hasNext) {
    const node = el("div", "bubble");
    node.style.borderRadius = corners(own, hasPrev, hasNext).map((corner) => `${corner}px`).join(" ");
    if (message.deleted) {
      node.classList.add("deleted");
      node.append(el("span", "tombstone", "This message has been deleted."));
      return node;
    }
    const body = el("div", "body", renderSpans(message.spans));
    sizeImages(body, message);
    if (message.reactions && message.reactions.length > 0) {
      node.append(body, el("div", "reaction-line", reactions(message), el("span", "meta", ...metaParts(message))));
    } else {
      // Room at the end of the last line, so the time sits beside the text, not over it.
      body.append(el("span", "meta-room", ...metaParts(message)));
      node.append(body, el("span", "meta inline", ...metaParts(message)));
    }
    return node;
  }

  function messageRow(message, hasPrev, hasNext) {
    if (message.own) {
      return el("div", "own", el("div", "own-column", bubble(message, true, hasPrev, hasNext)));
    }
    const lead = el("div", "lead");
    const column = el("div", "column");
    if (!hasPrev) {
      lead.append(face(message.sender_id, message.sender_name, AVATAR_SIZE));
      column.append(el("div", "author", message.sender_name || ""));
    }
    column.append(bubble(message, false, hasPrev, hasNext));
    return el("div", "others", lead, column);
  }

  function draw() {
    const rows = messages.map((message, index) => {
      const previous = messages[index - 1];
      const at = new Date(message.at);
      const row = el("div", "msg-row");
      if (!previous || !sameDay(new Date(previous.at), at)) {
        row.append(el("div", "day-separator", el("span", null, dayLabel(at))));
      }
      if (message.system) {
        row.append(el("div", "system-line", message.system));
        return row;
      }
      const hasPrev = joins(previous, message);
      const body = messageRow(message, hasPrev, joins(message, messages[index + 1]));
      body.style.paddingTop = `${hasPrev ? SERIES_GAP : SERIES_START_GAP}px`;
      row.append(body);
      return row;
    });
    runway.replaceChildren(...rows);
  }

  async function markRead() {
    const newest = messages[messages.length - 1];
    if (!newest || newest.id === lastRead || document.visibilityState !== "visible") return;
    lastRead = newest.id;
    const id = chatId;
    try {
      await api("POST", `/api/chats/${encode(id)}/read`);
      onRead(id);
    } catch (error) {
      lastRead = null;
      onError(error);
    }
  }

  async function loadOlder() {
    if (!more || loadingOlder === generation || messages.length === 0) return;
    const current = generation;
    loadingOlder = current;
    try {
      const page = await api("GET", messagesPath(chatId, messages[0].at));
      if (current !== generation) return;
      const known = new Set(messages.map((message) => message.id));
      const older = page.messages.filter((message) => !known.has(message.id));
      more = page.more && older.length > 0;
      const fromBottom = timeline.scrollHeight - timeline.scrollTop;
      messages = [...older, ...messages];
      draw();
      timeline.scrollTop = timeline.scrollHeight - fromBottom;
    } catch (error) {
      onError(error);
    } finally {
      if (loadingOlder === current) loadingOlder = null;
    }
  }

  function merge(page) {
    const fetched = page.messages;
    const newest = messages[messages.length - 1];
    // More new messages than one page: the gap cannot be filled, so start from the newest page.
    if (!newest || (page.more && fetched.length > 0 && fetched[0].at > newest.at)) {
      messages = fetched;
      more = page.more;
      return;
    }
    const byId = new Map(messages.map((message) => [message.id, message]));
    for (const message of fetched) byId.set(message.id, message);
    messages = [...byId.values()].sort((a, b) => (a.at < b.at ? -1 : a.at > b.at ? 1 : 0));
  }

  // Fetches the newest page again; one fetch at a time, and one more if asked meanwhile.
  async function refresh() {
    if (chatId === null) return;
    if (refreshing) {
      again = true;
      return;
    }
    refreshing = true;
    const current = generation;
    try {
      const page = await api("GET", messagesPath(chatId, null));
      if (current !== generation) return;
      const bottom = atBottom();
      const top = timeline.scrollTop;
      merge(page);
      draw();
      if (bottom) toBottom();
      else timeline.scrollTop = top;
      markRead();
    } catch (error) {
      onError(error);
    } finally {
      refreshing = false;
      if (again) {
        again = false;
        refresh();
      }
    }
  }

  return {
    element,
    async open(id) {
      if (id === chatId) return;
      chatId = id;
      const current = ++generation;
      messages = [];
      more = false;
      lastRead = null;
      element.classList.toggle("empty", id === null);
      composer.setChat(id);
      drawHeader();
      runway.replaceChildren();
      if (id === null) return;
      try {
        const page = await api("GET", messagesPath(id, null));
        if (current !== generation) return;
        messages = page.messages;
        more = page.more;
        draw();
        toBottom();
        markRead();
        // A first page that does not fill the view cannot scroll, so no scroll event asks for
        // older messages: ask until it overflows, the chat has no more, or a load adds nothing.
        while (current === generation && more && timeline.scrollTop < OLDER_THRESHOLD) {
          const count = messages.length;
          await loadOlder();
          if (messages.length === count) break;
        }
      } catch (error) {
        if (current !== generation) return;
        runway.replaceChildren(el("div", "timeline-problem", "Could not load the messages."));
        onError(error);
      }
    },
    current: () => chatId,
    changed: refresh,
    redrawHeader: drawHeader,
    visible() {
      markRead();
    },
  };
}
