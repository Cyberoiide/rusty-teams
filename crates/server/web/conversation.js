// The open chat (crates/app/src/views/conversation.rs): header with the "Chat" tab and those of
// features, the message timeline, the composer. message.js draws the messages. The server answers
// from its store; `sync` asks it to read the chat from Teams, and only a chat known to be complete
// is marked read.
import { api } from "./api.js";
import { chatAvatar, face } from "./avatar.js";
import { el, icon, keyedChildren } from "./dom.js";
import { messageItems } from "./message.js";
import { headerActions, headerTabs, shown, strips } from "./registry.js";
import { toast } from "./ui.js";

const PAGE = 50;
const MAX_PAGE = 100;
// How far back `reveal` looks for a message.
const MAX_REVEAL_PAGES = 20;
// The list and the messages may time one message a little apart.
const LIST_SLACK_MS = 1000;
const HEADER_AVATAR_SIZE = 36;
// Older messages load once the top is this close.
const OLDER_THRESHOLD = 300;
const BOTTOM_SLACK = 8;
// Chats whose newest page the page keeps, to show at once when one opens again.
const KEEP_CHATS = 20;
const SENT_KEPT_MS = 60000;

const encode = encodeURIComponent;

export function createConversation({ chatRow, composer, onRead, onError }) {
  let chatId = null;
  let messages = [];
  let more = false;
  let generation = 0;
  // The older page in flight, with the generation (open chat) it is for: a late answer for another
  // chat neither blocks nor frees this one.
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
  // The list time the shown messages are known to cover: `syncedAt` as it was when the page on the
  // screen was asked for. `null` until such a page is shown.
  let covered = null;
  // The header tab on the screen: "chat", or that of a feature, which lies over the messages.
  let tab = "chat";
  let tabContent = null;
  // Marked unread by the user: not marked read again until the chat is opened again.
  let keptUnread = false;
  // Where the messages are, for message.js and the features.
  let ctx = null;
  // The newest page of chats shown or asked for ahead lately, by chat, oldest first: what opens
  // at once until the server's answer replaces it.
  const kept = new Map();
  // Pages asked for before a click, by chat.
  const ahead = new Map();
  // Messages on their way to the server, by chat: `{ sendId, sentId, message }`, drawn after
  // the others until the server's page has `sentId`.
  const sending = new Map();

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
  const tabPane = el("div", "tab-pane");
  tabPane.hidden = true;
  const lines = shown(strips).map((strip) => ({ place: strip.place, ...strip.create() }));
  const linesAt = (place) => lines.filter((line) => line.place === place).map((line) => line.element);
  const element = el(
    "main",
    "island conversation empty",
    header,
    el("div", "header-divider"),
    el(
      "div",
      "conv-body",
      ...linesAt("top"),
      notice,
      timeline,
      ...linesAt("bottom"),
      composer.element,
      tabPane,
    ),
  );
  const rows = keyedChildren(runway);
  const headerItems = keyedChildren(header);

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

  function tabButton(id, label) {
    const button = el("button", id === tab ? "tab active" : "tab", label);
    button.type = "button";
    if (id === tab) button.setAttribute("aria-current", "page");
    button.addEventListener("click", () => showTab(id));
    return button;
  }

  function actionButton(action) {
    const button = el("button", "header-action", icon(action.icon, 20));
    button.type = "button";
    button.title = action.label;
    button.setAttribute("aria-label", action.label);
    button.addEventListener("click", () => action.run(chatRow(chatId), button));
    return button;
  }

  function drawHeader() {
    if (chatId === null) {
      headerItems.draw([]);
      return;
    }
    const chat = chatRow(chatId);
    const title = chat ? chat.title || "" : "";
    const tabs = [["chat", "Chat"], ...(chat ? shown(headerTabs, chat) : []).map(({ id, label }) => [id, label])];
    const actions = chat ? shown(headerActions, chat) : [];
    header.classList.toggle("tabbed", tabs.length > 1);
    const items = [
      {
        // Shown only in the phone layout, where the list and the chat take turns on the screen.
        id: "back",
        shown: null,
        build() {
          const back = el("a", "back-link", icon("arrow_back", 24));
          back.href = "#/";
          back.setAttribute("aria-label", "Back to chats");
          return back;
        },
      },
      {
        id: "avatar",
        shown: chat && [chat.id, chat.title, chat.kind, chat.muted, chat.picture, chat.members],
        build: () => (chat ? chatAvatar(chat, HEADER_AVATAR_SIZE) : face(null, title, HEADER_AVATAR_SIZE)),
      },
      { id: "title", shown: title, build: () => el("div", "title-column", el("div", "conv-title", title)) },
      {
        id: "tabs",
        shown: [tab, tabs],
        build: () => el("nav", "tabs", ...tabs.map(([id, label]) => tabButton(id, label))),
      },
    ];
    if (actions.length > 0) {
      items.push({
        id: "actions",
        shown: actions.map(({ id }) => id),
        build: () => el("div", "header-actions", ...actions.map(actionButton)),
      });
    }
    headerItems.draw(items);
  }

  // The messages stay where they are below the tab of a feature, but out of reach.
  function showTab(id) {
    if (tabContent && tabContent.close) tabContent.close();
    const entry = headerTabs.find((found) => found.id === id);
    tab = entry ? id : "chat";
    tabContent = entry ? entry.create(chatRow(chatId)) : null;
    tabPane.replaceChildren(...(entry ? [tabContent.element] : []));
    tabPane.hidden = !entry;
    timeline.inert = Boolean(entry);
    composer.element.inert = Boolean(entry);
    drawHeader();
    markRead();
  }

  function tellLines() {
    for (const line of lines) line.setChat(chatId === null ? null : chatRow(chatId));
  }

  function keep(id, page) {
    kept.delete(id);
    kept.set(id, page);
    if (kept.size > KEEP_CHATS) kept.delete(kept.keys().next().value);
  }

  // The newest page of `id`: the one asked for ahead, if it is still on its way and does not fail.
  function newest(id) {
    const early = ahead.get(id);
    ahead.delete(id);
    const asked = () => api("GET", messagesPath(id, null));
    return early ? early.catch(asked) : asked();
  }

  // A row whose message did not change keeps its node.
  function draw() {
    keep(chatId, { messages: messages.slice(-PAGE), more: more || messages.length > PAGE });
    const known = new Set(messages.map((message) => message.id));
    // One the server took and never shows is not kept for ever.
    const own = (sending.get(chatId) || []).filter(
      (entry) => !known.has(entry.sentId) && (!entry.sentId || Date.now() - Date.parse(entry.message.at) < SENT_KEPT_MS),
    );
    if (own.length > 0) sending.set(chatId, own);
    else sending.delete(chatId);
    // A live update can bring a message before its send is answered: each own message that came
    // after a send and that no answered send claims stands for one unanswered send, oldest first.
    const claimed = new Set(own.map((entry) => entry.sentId));
    let stoodFor = 0;
    const shown = own.filter((entry) => {
      if (entry.sentId) return true;
      const came = messages.filter((message) => message.own && !claimed.has(message.id) && !entry.seen.has(message.id));
      if (came.length <= stoodFor) return true;
      stoodFor += 1;
      return false;
    });
    rows.draw(messageItems([...messages, ...shown.map((entry) => entry.message)], ctx));
  }

  async function markRead() {
    const newest = messages[messages.length - 1];
    if (!complete || covered === null || !newest || document.visibilityState !== "visible") return;
    if (keptUnread || tab !== "chat") return;
    const ahead = behindList() ? chatRow(chatId).at : null;
    // `/read` marks everything the server has, so not while some of it is not shown. After a sync
    // that knew the list's time, that time is of something the page never shows, once a page
    // asked for after that sync is on the screen.
    if (ahead !== null && ahead > covered) return;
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

  // Resolves once the older page is drawn, also for a second caller.
  function loadOlder() {
    if (!more || messages.length === 0) return Promise.resolve();
    if (loadingOlder?.generation !== generation) loadingOlder = { generation, done: fetchOlder() };
    return loadingOlder.done;
  }

  async function fetchOlder() {
    const current = generation;
    const oldest = messages[0].id;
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
      if (loadingOlder?.generation === current) loadingOlder = null;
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
      const known = complete ? syncedAt : null;
      const page = await api("GET", messagesPath(chatId, null, limit));
      if (current !== generation) return;
      const bottom = pinned || atBottom();
      merge(page);
      draw();
      covered = known;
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
      if (current === generation) {
        notice.hidden = false;
        // The login of Teams expired: ask again once it is back.
        offline = error.status === 503;
      }
      onError(error);
      return;
    } finally {
      syncing -= 1;
    }
    await refresh();
  }

  // Scrolls to a message of the open chat, paging back until it is there. False when it is not.
  async function reveal(messageId) {
    const current = generation;
    for (let page = 0; page < MAX_REVEAL_PAGES && more && !rows.node(messageId); page++) {
      const oldest = messages[0]?.id;
      await loadOlder();
      if (current !== generation) return false;
      if (messages[0]?.id === oldest) break;
    }
    const row = rows.node(messageId);
    if (!row) {
      toast("This message could not be found.");
      return false;
    }
    if (tab !== "chat") showTab("chat");
    row.scrollIntoView({ block: "center" });
    lastTop = timeline.scrollTop;
    pinned = atBottom();
    row.classList.add("revealed");
    row.addEventListener("animationend", () => row.classList.remove("revealed"), { once: true });
    return true;
  }

  // What the store has at once, then what Teams has.
  function catchUp() {
    refresh();
    sync();
  }

  const conversation = {
    element,
    // `messageId`: scrolls to that message instead of the newest one.
    async open(id, messageId = null) {
      if (id === chatId) {
        if (messageId !== null) await reveal(messageId);
        return;
      }
      chatId = id;
      const current = ++generation;
      ctx = { chatId: id, message: conversation.message, refresh, redraw: conversation.redraw };
      keptUnread = false;
      messages = [];
      more = false;
      lastRead = null;
      complete = false;
      listedAt = "";
      syncedAt = "";
      covered = null;
      rows.forget();
      notice.hidden = true;
      element.classList.toggle("empty", id === null);
      composer.setChat(id);
      showTab("chat");
      tellLines();
      runway.replaceChildren();
      if (id === null) return;
      const shownBefore = kept.get(id);
      if (shownBefore) {
        messages = shownBefore.messages;
        more = shownBefore.more;
        draw();
        toBottom();
      }
      try {
        const page = await newest(id);
        if (current !== generation) return;
        const bottom = pinned || atBottom();
        merge(page);
        draw();
        if (bottom) toBottom();
        if (messageId !== null) await reveal(messageId);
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
          conversation.open(id, messageId);
        });
        runway.replaceChildren(el("div", "timeline-problem", "Could not load the messages. ", again));
        onError(error);
      }
    },
    current: () => chatId,
    // A pointer or a finger is on the row of `id`: its newest page is on its way before the click.
    prefetch(id) {
      if (id === chatId || kept.has(id) || ahead.has(id)) return;
      const asked = api("GET", messagesPath(id, null));
      ahead.set(id, asked);
      asked
        .then((page) => id !== chatId && keep(id, page))
        .catch(() => {})
        .finally(() => ahead.get(id) === asked && ahead.delete(id));
    },
    // Shows `text` at the end of `id` at once, as `me` sent it, until `sent` or `failed`.
    sending(id, sendId, text, me) {
      const message = {
        id: `sending-${sendId}`,
        sender_id: me?.id ?? null,
        sender_name: me?.name ?? "",
        at: new Date().toISOString(),
        own: true,
        edited: false,
        deleted: false,
        system: null,
        spans: [{ t: "text", v: text }],
        reactions: [],
        images: [],
        sending: true,
      };
      // Own messages already there are not this one, even with the same text, nor are the ones
      // earlier sends were answered with.
      const there = id === chatId ? messages : kept.get(id)?.messages || [];
      const earlier = sending.get(id) || [];
      const seen = new Set([
        ...there.filter((found) => found.own).map((found) => found.id),
        ...earlier.map((entry) => entry.sentId).filter(Boolean),
      ]);
      sending.set(id, [...earlier, { sendId, sentId: null, seen, message }]);
      if (id === chatId) {
        draw();
        toBottom();
      }
    },
    // The server has it as `sentId`: it stays until a page of the chat has that message.
    sent(id, sendId, sentId) {
      const entry = (sending.get(id) || []).find((found) => found.sendId === sendId);
      if (entry) entry.sentId = sentId;
      // A live update may have brought it already.
      if (id === chatId) draw();
    },
    failed(id, sendId) {
      const left = (sending.get(id) || []).filter((entry) => entry.sendId !== sendId);
      if (left.length > 0) sending.set(id, left);
      else sending.delete(id);
      if (id === chatId) draw();
    },
    message: (id) => messages.find((message) => message.id === id),
    refresh,
    catchUp,
    reveal,
    // Shows the tab of a feature, or "chat".
    showTab,
    // After "mark as unread": the page would mark the chat read again at once. `false` when
    // that did not work. Gives whether it was kept unread before. `again` false: what was marked
    // read before is not marked again.
    keepUnread(kept = true, again = true) {
      const before = keptUnread;
      keptUnread = kept;
      if (again) lastRead = null;
      if (!kept) markRead();
      return before;
    },
    // After a new chat list.
    listed() {
      drawHeader();
      tellLines();
      if (offline && syncing === 0) sync();
      else syncIfMissed();
    },
    // Draws one message again, for what a feature knows beside the message, or without an id all
    // of them and the header, for new photos.
    redraw(id) {
      rows.forget(id);
      if (id === undefined) {
        headerItems.forget();
        drawHeader();
      }
      if (messages.length === 0) return;
      const bottom = pinned || atBottom();
      const top = timeline.scrollTop;
      draw();
      if (bottom) toBottom();
      else timeline.scrollTop = top;
    },
  };
  return conversation;
}
