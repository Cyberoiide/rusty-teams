// The open chat (crates/app/src/views/conversation.rs and message_row.rs): header with the
// "Chat" tab, the message timeline, the composer. The server answers from its store; `sync` asks it
// to read the chat from Teams, and only a chat known to be complete is marked read.
import { api } from "./api.js";
import { chatAvatar, face } from "./avatar.js";
import { el, icon } from "./dom.js";
import { renderSpans } from "./spans.js";
import { clock, dayLabel, sameDay } from "./time.js";

const PAGE = 50;
const MAX_PAGE = 100;
// The list and the messages may time one message a little apart.
const LIST_SLACK_MS = 1000;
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
  let lastTop = 0;
  let lastRead = null;
  // The last sync worked and nothing was missed since: what is shown is what Teams has.
  let complete = false;
  let syncing = 0;
  // The server had no Teams to ask: ask again when it has news.
  let offline = false;
  // The time the chat list had at the last sync, so one unknown time asks once.
  let listedAt = "";
  // The latest of those times whose sync worked.
  let syncedAt = "";
  // The row drawn for each message id, with the key of what it shows.
  let rows = new Map();

  function tryAgain(onClick) {
    const button = el("button", "notice-action", "Try again");
    button.type = "button";
    button.addEventListener("click", onClick);
    return button;
  }

  const header = el("header", "conv-header");
  const runway = el("div", "runway");
  const timeline = el("div", "timeline", runway);
  const notice = el("div", "chat-notice", "Could not check Teams for new messages. ", tryAgain(() => sync()));
  notice.setAttribute("role", "status");
  notice.hidden = true;
  const element = el(
    "main",
    "island conversation empty",
    header,
    el("div", "header-divider"),
    notice,
    timeline,
    composer.element,
  );

  const atBottom = () => timeline.scrollHeight - timeline.scrollTop - timeline.clientHeight < BOTTOM_SLACK;
  function toBottom() {
    timeline.scrollTop = timeline.scrollHeight;
    lastTop = timeline.scrollTop;
    pinned = true;
  }

  timeline.addEventListener("scroll", () => {
    // Off the bottom without moving up: only the timeline got shorter, as when a notice appears.
    if (atBottom()) pinned = true;
    else if (timeline.scrollTop < lastTop) pinned = false;
    lastTop = timeline.scrollTop;
    if (timeline.scrollTop < OLDER_THRESHOLD) loadOlder();
  });
  // Pictures and a growing composer change heights: stay at the newest message if there.
  runway.addEventListener("load", () => pinned && toBottom(), true);
  new ResizeObserver(() => pinned && toBottom()).observe(timeline);

  const messagesPath = (id, before, limit = PAGE) =>
    `/api/chats/${encode(id)}/messages?limit=${limit}${before ? `&before=${encode(before)}` : ""}`;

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
        el("span", "reaction-emoji", reaction.label || reaction.emoji),
        el("span", "reaction-count", String(reaction.count)),
      );
      pill.type = "button";
      pill.disabled = !reaction.supported;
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

  function timelineRow(message, hasPrev, hasNext, day) {
    const row = el("div", "msg-row");
    if (day !== null) row.append(el("div", "day-separator", el("span", null, day)));
    if (message.system) {
      row.append(el("div", "system-line", message.system));
      return row;
    }
    const body = messageRow(message, hasPrev, hasNext);
    body.style.paddingTop = `${hasPrev ? SERIES_GAP : SERIES_START_GAP}px`;
    row.append(body);
    return row;
  }

  // A row whose message did not change keeps its node, and stays in the page while others come and
  // go: a node taken out loses its text selection, a touch on it and a playing video.
  function draw() {
    const drawn = new Map();
    messages.forEach((message, index) => {
      const previous = messages[index - 1];
      const at = new Date(message.at);
      const day = !previous || !sameDay(new Date(previous.at), at) ? dayLabel(at) : null;
      const shown = [message, joins(previous, message), joins(message, messages[index + 1]), day];
      const key = JSON.stringify(shown);
      const kept = rows.get(message.id);
      drawn.set(message.id, kept && kept.key === key ? kept : { key, node: timelineRow(...shown) });
    });
    rows = drawn;
    const nodes = new Set([...rows.values()].map((row) => row.node));
    for (const child of [...runway.children]) if (!nodes.has(child)) child.remove();
    let next = runway.firstChild;
    for (const node of nodes) {
      if (node === next) next = next.nextSibling;
      else runway.insertBefore(node, next);
    }
  }

  async function markRead() {
    const newest = messages[messages.length - 1];
    if (!complete || !newest || document.visibilityState !== "visible") return;
    const ahead = behindList() ? chatRow(chatId).at : null;
    // `/read` marks everything the server has, so not while some of it is not shown. After a sync
    // that knew the list's time, that time is of something the page never shows.
    if (ahead !== null && ahead > syncedAt) return;
    const upTo = ahead ?? newest.id;
    if (upTo === lastRead) return;
    lastRead = upTo;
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
    const oldest = messages[0].id;
    loadingOlder = current;
    try {
      const page = await api("GET", messagesPath(chatId, messages[0].at));
      // Also when a refresh started over from the newest page meanwhile: this one no longer fits.
      if (current !== generation || messages[0].id !== oldest) return;
      const known = new Set(messages.map((message) => message.id));
      const older = page.messages.filter((message) => !known.has(message.id));
      more = page.more;
      if (older.length === 0) return;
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
    // This page does not reach back to a shown message, so some between may be missing: start over
    // from the newest page.
    const apart =
      fetched.length > 0 && fetched[0].at > messages[0]?.at && !messages.some((message) => message.id === fetched[0].id);
    if (messages.length === 0 || (page.more && apart)) {
      messages = fetched;
      more = page.more;
      return;
    }
    const byId = new Map(messages.map((message) => [message.id, message]));
    for (const message of fetched) byId.set(message.id, message);
    if (fetched.length > 0 && fetched[0].at <= messages[0].at) more = page.more;
    messages = [...byId.values()].sort((a, b) => (a.at < b.at ? -1 : a.at > b.at ? 1 : 0));
  }

  // Fetches the newest messages again; one fetch at a time, and one more if asked meanwhile.
  // shortcut: an edit further back than MAX_PAGE messages shows once the chat is opened again,
  // fetch the one message if that is ever missed.
  async function refresh() {
    if (chatId === null) return;
    if (refreshing) {
      again = true;
      return;
    }
    refreshing = true;
    const current = generation;
    try {
      const limit = Math.min(Math.max(messages.length, PAGE), MAX_PAGE);
      const page = await api("GET", messagesPath(chatId, null, limit));
      if (current !== generation) return;
      const bottom = pinned || atBottom();
      merge(page);
      draw();
      // Not at the bottom the position is left alone: setting it stops a scroll on iOS.
      if (bottom) toBottom();
      markRead();
    } catch (error) {
      onError(error);
    } finally {
      refreshing = false;
      if (again) {
        again = false;
        refresh();
      } else {
        syncIfMissed();
      }
    }
  }

  // The chat list knows a newer message than the timeline shows: it was missed on the way.
  function behindList() {
    const chat = chatId === null ? null : chatRow(chatId);
    const newest = messages[messages.length - 1];
    return Boolean(chat && chat.at && newest) && new Date(chat.at) - new Date(newest.at) > LIST_SLACK_MS;
  }

  function syncIfMissed() {
    if (syncing === 0 && !refreshing && behindList() && chatRow(chatId).at !== listedAt) sync();
  }

  // Has the server read what it lacks from Teams, then shows it and marks the chat read.
  async function sync() {
    if (chatId === null) return;
    const current = generation;
    const listed = chatRow(chatId)?.at || "";
    listedAt = listed;
    complete = false;
    syncing += 1;
    try {
      const answer = await api("POST", `/api/chats/${encode(chatId)}/sync`);
      if (current !== generation) return;
      complete = answer.synced;
      if (answer.synced && listed > syncedAt) syncedAt = listed;
      offline = !answer.synced;
      notice.hidden = true;
    } catch (error) {
      if (current === generation) notice.hidden = false;
      onError(error);
      return;
    } finally {
      syncing -= 1;
    }
    await refresh();
  }

  // What the store has at once, then what Teams has.
  function catchUp() {
    refresh();
    sync();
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
      complete = false;
      listedAt = "";
      syncedAt = "";
      rows.clear();
      notice.hidden = true;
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
        await sync();
        // A first page that does not fill the view cannot scroll, so no scroll event asks for
        // older messages: ask until it overflows, the chat has no more, or a load adds nothing.
        while (current === generation && more && timeline.scrollTop < OLDER_THRESHOLD) {
          const count = messages.length;
          await loadOlder();
          if (messages.length === count) break;
        }
      } catch (error) {
        if (current !== generation) return;
        const again = tryAgain(() => {
          // `open` does nothing for the chat already open.
          chatId = null;
          this.open(id);
        });
        runway.replaceChildren(el("div", "timeline-problem", "Could not load the messages. ", again));
        onError(error);
      }
    },
    current: () => chatId,
    changed: refresh,
    catchUp,
    // After a new chat list.
    listed() {
      drawHeader();
      if (offline && syncing === 0) sync();
      else syncIfMissed();
    },
    // New photos: the faces are drawn again.
    redraw() {
      drawHeader();
      if (messages.length === 0) return;
      const bottom = pinned || atBottom();
      const top = timeline.scrollTop;
      rows.clear();
      draw();
      if (bottom) toBottom();
      else timeline.scrollTop = top;
    },
  };
}
