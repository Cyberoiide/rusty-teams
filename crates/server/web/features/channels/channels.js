// Teams and their channels (crates/app/src/views/sidebar.rs, post_card.rs, app-ui-kit
// channel_tabs.rs): the teams list with unread names and mention counts, a channel's posts as cards
// with their newest replies, its Files tab and its other tabs, a thread, and posting and replying.
// Addresses: `#/teams`, `#/teams/<channel>`, `#/teams/<channel>/files`, `#/teams/<channel>/post/<root>`.
// Like a chat, a channel is shown from the store, synced, and only marked read after a sync worked.
import { api } from "../../api.js";
import { face } from "../../avatar.js";
import { createComposer } from "../../composer.js";
import { el, icon, keyedChildren } from "../../dom.js";
import { messageItems } from "../../message.js";
import { app, guard, live, rail, views } from "../../registry.js";
import { listTime } from "../../time.js";
import { menu, toast } from "../../ui.js";

const PAGE = 50;
const MAX_PAGE = 100;
const CHANGE_MS = 300;
// Older posts load once the end of the list is this close.
const OLDER_THRESHOLD = 300;
const MAX_EMPTY_PAGES = 3;
// The list and the posts may time one message a little apart.
const LIST_SLACK_MS = 1000;
const BOTTOM_SLACK = 8;
const MAX_SUBJECT = 250;
const TEAM_AVATAR_SIZE = 20;
const COLLAPSED_KEY = "rt.channels.collapsed-teams";
const SUBJECTS_KEY = "rt.channels.subjects";
const LEVELS = [
  ["banner", "Banner and activity"],
  ["feed", "Activity only"],
  ["off", "Off"],
];
const LEVEL_ICONS = { banner: "notifications", off: "notifications_off" };

const encode = encodeURIComponent;
const channelPath = (id, rest = "") => `/api/channels/${encode(id)}${rest}`;
const channelHref = (id, rest = "") => `#/teams/${encode(id)}${rest}`;
const threadHref = (id, root) => channelHref(id, `/post/${encode(root)}`);
const external = (url) => typeof url === "string" && url.startsWith("https://");
const time = (iso) => (iso ? Date.parse(iso) : 0);

let teams = [];
let anyUnread = false;
let listLoading = false;
let listAgain = false;
let listTimer = null;
// The view, once it was opened.
let view = null;

function channelOf(id) {
  for (const team of teams) {
    const channel = team.channels.find((found) => found.id === id);
    if (channel) return { team, channel };
  }
  return null;
}

const wantsRead = (channel) => Boolean(channel && (channel.unread || channel.mentions > 0));

async function refreshTeams() {
  if (listLoading) {
    listAgain = true;
    return;
  }
  listLoading = true;
  try {
    const answer = await api("GET", "/api/teams");
    teams = Array.isArray(answer && answer.teams) ? answer.teams : [];
    const unread = teams.some((team) => team.channels.some(wantsRead));
    if (unread !== anyUnread) {
      anyUnread = unread;
      if (app.drawRail) app.drawRail();
    }
    if (view) guard(() => view.listed());
  } catch (error) {
    if (app.failed) app.failed(error);
  } finally {
    listLoading = false;
    if (listAgain) {
      listAgain = false;
      refreshTeams();
    }
  }
}

function teamsSoon() {
  clearTimeout(listTimer);
  listTimer = setTimeout(refreshTeams, CHANGE_MS);
}

// rows::replies_label with the state.replies.* strings: first names, each once.
export function repliesLabel(count, repliers) {
  const names = [];
  for (const name of repliers || []) {
    const first = name.trim().split(/\s+/)[0] || name;
    if (!names.includes(first)) names.push(first);
  }
  const [first, second, third] = names;
  let people;
  if (names.length === 0) return count === 1 ? `${count} reply` : `${count} replies`;
  if (names.length === 1) people = first;
  else if (names.length === 2) people = `${first} and ${second}`;
  else if (names.length === 3) people = `${first}, ${second} and ${third}`;
  else people = `${first}, ${second} and ${names.length - 2} others`;
  return count === 1 ? `${count} reply from ${people}` : `${count} replies from ${people}`;
}

function loadKept(key) {
  try {
    return JSON.parse(localStorage.getItem(key) || "[]");
  } catch {
    return [];
  }
}

function keep(key, entries) {
  try {
    localStorage.setItem(key, JSON.stringify([...entries]));
  } catch {
    // Private mode: it lives as long as the page.
  }
}

function tryAgain(onClick) {
  const button = el("button", "notice-action", "Try again");
  button.type = "button";
  button.addEventListener("click", onClick);
  return button;
}

function sizeLabel(bytes) {
  if (!(bytes > 0)) return "";
  const units = ["B", "KB", "MB", "GB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${unit === 0 ? value : value.toFixed(1)} ${units[unit]}`;
}

function notificationsMenu(channel, anchor) {
  const now = channel.notifications || { level: "feed", include_replies: false };
  const set = (body) => async () => {
    try {
      await api("PUT", channelPath(channel.id, "/notifications"), body);
    } catch (error) {
      app.failed(error);
      toast("Couldn't change notifications");
    }
    refreshTeams();
  };
  menu(anchor, [
    { node: el("div", "channels-menu-title", "Notifications") },
    ...LEVELS.map(([level, label]) => ({
      label,
      checked: now.level === level,
      run: set({ level, include_replies: level !== "off" && Boolean(now.include_replies) }),
    })),
    null,
    {
      label: "Include thread replies",
      checked: now.level !== "off" && Boolean(now.include_replies),
      disabled: now.level === "off",
      run: set({ level: now.level, include_replies: !now.include_replies }),
    },
  ]);
}

function privateIcon() {
  const node = icon("lock", 14);
  node.setAttribute("role", "img");
  node.setAttribute("aria-label", "Private");
  return node;
}

function createList() {
  const collapsed = new Set(loadKept(COLLAPSED_KEY));
  const body = el("div", "channels-teams");
  const items = keyedChildren(body);
  const element = el(
    "aside",
    "island sidebar channels-list",
    el("div", "page-header", el("h1", "page-title", "Teams")),
    body,
  );

  function toggle(id) {
    if (collapsed.has(id)) collapsed.delete(id);
    else collapsed.add(id);
    keep(COLLAPSED_KEY, collapsed);
    draw(selectedId);
  }

  function teamRow(team, isCollapsed) {
    const mentions = isCollapsed ? team.channels.reduce((sum, channel) => sum + (channel.mentions || 0), 0) : 0;
    const node = el(
      "button",
      "channels-team",
      icon(isCollapsed ? "keyboard_arrow_right" : "keyboard_arrow_down", 16),
      face(null, team.name, TEAM_AVATAR_SIZE),
      el("span", "channels-team-name", team.name || ""),
      mentions > 0 ? el("span", "count-badge", String(mentions)) : null,
    );
    node.type = "button";
    node.classList.toggle("unread", isCollapsed && team.channels.some(wantsRead));
    node.setAttribute("aria-expanded", String(!isCollapsed));
    node.addEventListener("click", () => toggle(team.id));
    return node;
  }

  function channelRow(channel, selected) {
    const level = channel.notifications && channel.notifications.level;
    const link = el(
      "a",
      "channels-row-link",
      el("span", "channels-name", channel.name || ""),
      channel.private ? privateIcon() : null,
      LEVEL_ICONS[level] ? icon(LEVEL_ICONS[level], 14) : null,
      channel.mentions > 0 ? el("span", "count-badge", String(channel.mentions)) : null,
    );
    link.href = channelHref(channel.id);
    if (selected) link.setAttribute("aria-current", "page");
    const more = el("button", "channels-row-more", icon("more_horiz", 16));
    more.type = "button";
    more.title = "More options";
    more.setAttribute("aria-label", "More options");
    more.addEventListener("click", () => notificationsMenu(channel, more));
    const node = el("div", "channels-row", link, more);
    node.classList.toggle("selected", selected);
    node.classList.toggle("unread", Boolean(channel.unread));
    node.addEventListener("contextmenu", (event) => {
      event.preventDefault();
      notificationsMenu(channel, { x: event.clientX, y: event.clientY });
    });
    return node;
  }

  let selectedId = null;
  function draw(openId) {
    selectedId = openId;
    const rows = [];
    for (const team of teams) {
      const isCollapsed = collapsed.has(team.id);
      rows.push({ id: `team ${team.id}`, shown: [team, isCollapsed], build: () => teamRow(team, isCollapsed) });
      if (isCollapsed) continue;
      for (const channel of team.channels) {
        const selected = channel.id === openId;
        rows.push({ id: `channel ${channel.id}`, shown: [channel, selected], build: () => channelRow(channel, selected) });
      }
    }
    items.draw(rows);
  }

  return { element, draw };
}

function createView() {
  const list = createList();

  let channelId = null;
  // "posts", "files" or "thread".
  let tab = "posts";
  let root = null;
  let generation = 0;
  let posts = [];
  let more = false;
  let oldest = null;
  let seenTo = 0;
  // The older pages in flight, or `null`. Starting over drops them.
  let loadingOlder = null;
  let olderLoaded = false;
  let refreshing = false;
  let again = false;
  // The last sync of this channel worked: what the store has is what Teams has.
  let synced = false;
  // The time the list had for the channel when that sync was asked for.
  let syncedAt = 0;
  // `syncedAt` as it was when the posts on the screen were asked for; `null` before such posts.
  let covered = null;
  // The list time a sync was last asked for, so one unknown time asks once.
  let askedAt = 0;
  // Syncs and first pages under way, and the number of the latest sync: an older one that ends
  // later says nothing about what came after it.
  let syncing = 0;
  let latestSync = 0;
  // A sync of this channel was answered: only then is an empty channel empty.
  let answered = false;
  // The server had no Teams to ask: ask again when it has news.
  let offline = false;
  let lastRead = null;
  let tabs = [];
  let thread = null;
  let threadGeneration = 0;
  let changeTimer = null;
  let boxOpen = false;
  const subjects = new Map(loadKept(SUBJECTS_KEY));
  const composers = new Map();
  // Where the messages of the thread are, for message.js and the features. Each card has its own.
  let threadCtx = null;

  const header = el("header", "conv-header channels-header");
  const headerItems = keyedChildren(header);
  const cardsBox = el("div", "channels-cards");
  const cards = keyedChildren(cardsBox);
  // The cards on the screen by root id: `{ node, draw(post), forget(messageId) }`.
  const drawn = new Map();
  const postsNote = el("div", "channels-note");
  postsNote.hidden = true;
  const syncNote = el("div", "chat-notice", "Could not check Teams for new messages. ", tryAgain(() => syncChannel()));
  syncNote.setAttribute("role", "status");
  syncNote.hidden = true;
  const postsScroll = el("div", "channels-scroll", el("div", "channels-feed", cardsBox, postsNote));
  postsScroll.addEventListener("scroll", () => {
    if (postsScroll.scrollHeight - postsScroll.scrollTop - postsScroll.clientHeight < OLDER_THRESHOLD) loadOlder();
  });

  const startPost = el(
    "button",
    "channels-start",
    face(app.me && app.me.id, app.me && app.me.name, 32),
    el("span", null, "Post in channel"),
  );
  startPost.type = "button";
  startPost.addEventListener("click", () => {
    boxOpen = true;
    drawBox();
    current()?.input.focus();
  });
  const subject = el("input", "channels-subject-input");
  subject.type = "text";
  subject.placeholder = "Add a subject";
  subject.setAttribute("aria-label", "Add a subject");
  subject.maxLength = MAX_SUBJECT;
  subject.addEventListener("input", () => {
    setSubject(channelId, subject.value);
  });
  const cancel = el("button", "channels-cancel", icon("close", 16));
  cancel.type = "button";
  cancel.title = "Cancel";
  cancel.setAttribute("aria-label", "Cancel");
  cancel.addEventListener("click", () => {
    boxOpen = false;
    drawBox();
  });
  const box = el("div", "channels-box", el("div", "channels-box-line", subject, cancel));
  const newPost = el("div", "channels-new", startPost, box);
  const postsPane = el("div", "channels-pane", syncNote, postsScroll, newPost);

  const filesBox = el("div", "channels-files");
  const filesPane = el("div", "channels-pane", el("div", "channels-scroll", filesBox));

  const threadRunway = el("div", "runway channels-runway");
  const threadRows = keyedChildren(threadRunway);
  const threadScroll = el("div", "timeline", threadRunway);
  const replyComposer = createComposer({
    send: sendReply,
    onUnsure: catchUp,
    kind: "channel",
    placeholder: "Reply",
    sendLabel: "Reply",
    enterSends: false,
  });
  const threadPane = el("div", "channels-pane", threadScroll, replyComposer.element);

  const main = el(
    "main",
    "island channels-main empty",
    header,
    el("div", "header-divider"),
    el("div", "channels-body", postsPane, filesPane, threadPane),
  );

  // The post box of a channel: its button names the channel.
  function composerFor(id) {
    const name = channelOf(id)?.channel.name || "";
    let found = composers.get(id);
    if (!found || found.name !== name) {
      const composer = createComposer({
        send: sendPost,
        onUnsure: catchUp,
        kind: "channel",
        placeholder: "Type a message",
        sendLabel: name ? `Post to ${name}` : "Post",
        enterSends: false,
      });
      composer.setChat(id, `channels:post:${id}`);
      found = { name, composer };
      composers.set(id, found);
    }
    return found.composer;
  }

  const current = () => (channelId === null ? null : composerFor(channelId));

  function drawBox() {
    const composer = current();
    if (!composer) return;
    if (box.lastChild !== composer.element) {
      if (box.childNodes.length > 1) box.lastChild.remove();
      box.append(composer.element);
    }
    subject.value = subjects.get(channelId) || "";
    startPost.hidden = boxOpen;
    box.hidden = !boxOpen;
    // Its height was measured while hidden.
    if (boxOpen) composer.refresh();
  }

  function setSubject(id, text) {
    if (text) subjects.set(id, text);
    else subjects.delete(id);
    keep(SUBJECTS_KEY, subjects);
  }

  async function sendPost(id, payload) {
    const said = subjects.get(id) || "";
    try {
      await api("POST", channelPath(id, "/posts"), { ...payload, subject: said.trim() });
    } catch (error) {
      app.failed(error);
      throw error;
    }
    // What was typed since is for the next post.
    if ((subjects.get(id) || "") === said) setSubject(id, "");
    if (id !== channelId) return;
    boxOpen = hasDraft(id);
    drawBox();
    // The own post comes first.
    postsScroll.scrollTop = 0;
    catchUp(id);
  }

  async function sendReply(id, payload) {
    // The composer calls this at once, so the thread on the screen is the one written in.
    const to = root;
    try {
      await api("POST", channelPath(id, `/posts/${encode(to)}/replies`), payload);
    } catch (error) {
      app.failed(error);
      throw error;
    }
    if (to === root) refreshThread(true);
    catchUp(id);
  }

  const hasDraft = (id) => Boolean(subjects.get(id) || composerFor(id).input.value);

  function tabLink(id, label, href) {
    const node = el("a", id === tab ? "tab active" : "tab", label);
    node.href = href;
    if (id === tab) node.setAttribute("aria-current", "page");
    return node;
  }

  function backLink() {
    const back = el("a", "back-link", icon("arrow_back", 24));
    back.href = "#/teams";
    back.setAttribute("aria-label", "Back to teams");
    return back;
  }

  function threadBack(id) {
    const back = el("a", "channels-back", icon("arrow_back", 16), el("span", null, "Back to channel"));
    back.href = channelHref(id);
    return back;
  }

  function otherTab({ name, url }) {
    const node = el("a", "tab channels-tab-link", name || "", el("span", "channels-arrow", "↗"));
    node.href = url;
    node.target = "_blank";
    node.rel = "noopener noreferrer";
    return node;
  }

  // An item that shows the same keeps its node, or a tap during a refresh would be lost.
  function drawHeader() {
    const id = channelId;
    if (id === null) return headerItems.draw([]);
    header.classList.toggle("tabbed", tab !== "thread");
    if (tab === "thread") {
      return headerItems.draw([
        { id: "thread-back", shown: id, build: () => threadBack(id) },
        // The subject is in the first message, whole.
        { id: "thread-title", shown: null, build: () => el("div", "title-column", el("div", "conv-title", "Conversation")) },
      ]);
    }
    const found = channelOf(id);
    const [name, team] = found ? [found.channel.name, found.team.name] : ["", ""];
    const others = tabs.filter((entry) => external(entry.url));
    headerItems.draw([
      { id: "back", shown: null, build: backLink },
      {
        id: "title",
        shown: [name, team],
        build: () => el("div", "title-column", el("div", "conv-title", name), el("div", "channels-team-label", team)),
      },
      {
        id: "tabs",
        shown: [id, tab, others],
        build: () =>
          el(
            "nav",
            "tabs",
            tabLink("posts", "Posts", channelHref(id)),
            tabLink("files", "Files", channelHref(id, "/files")),
            ...others.map(otherTab),
          ),
      },
    ]);
  }

  function showPanes() {
    main.classList.toggle("empty", channelId === null);
    postsPane.hidden = tab !== "posts";
    filesPane.hidden = tab !== "files";
    threadPane.hidden = tab !== "thread";
  }

  // One post. Its node stays as long as the post is shown, and so does each part that did not change.
  function createCard(id, rootId) {
    const ctx = { chatId: id, message: findMessage, refresh: () => refreshCard(rootId), redraw };
    const node = el("article", "channels-card");
    const parts = keyedChildren(node);
    const rootBox = el("div", "channels-root");
    const rootRows = keyedChildren(rootBox);
    const replies = el("div", "channels-replies");
    const replyRows = keyedChildren(replies);
    const link = (className, ...children) => {
      const made = el("a", className, ...children);
      made.href = threadHref(id, rootId);
      return made;
    };
    const footer = el("div", "channels-footer", link("channels-reply", icon("reply", 16), el("span", null, "Reply")));
    return {
      node,
      draw(post) {
        const hidden = (post.reply_count || 0) - post.replies.length;
        const label = hidden > 0 ? repliesLabel(hidden, post.hidden_repliers) : "";
        rootRows.draw(messageItems([post.root], ctx));
        replyRows.draw(messageItems(post.replies, ctx));
        parts.draw(
          [
            post.subject && { id: "subject", shown: post.subject, build: () => el("div", "channels-subject", post.subject) },
            { id: "root", shown: null, build: () => rootBox },
            label && { id: "more", shown: label, build: () => link("channels-more-replies", label) },
            post.replies.length > 0 && { id: "replies", shown: null, build: () => replies },
            { id: "footer", shown: null, build: () => footer },
          ].filter(Boolean),
        );
      },
      forget(messageId) {
        rootRows.forget(messageId);
        replyRows.forget(messageId);
      },
    };
  }

  // Posts above the first one in view come and go without moving what is under the finger.
  function drawPosts() {
    const edge = postsScroll.getBoundingClientRect().top;
    const topOf = (node) => node.getBoundingClientRect().top;
    const first =
      postsScroll.scrollTop > 0 && [...cardsBox.children].find((node) => node.getBoundingClientRect().bottom > edge);
    const before = first ? topOf(first) : 0;
    const ids = new Set(posts.map((post) => post.root.id));
    for (const id of drawn.keys()) if (!ids.has(id)) drawn.delete(id);
    for (const post of posts) {
      const id = post.root.id;
      if (!drawn.has(id)) drawn.set(id, createCard(channelId, id));
      drawn.get(id).draw(post);
    }
    cards.draw(posts.map(({ root: { id } }) => ({ id, shown: null, build: () => drawn.get(id).node })));
    if (first && first.isConnected) {
      const moved = topOf(first) - before;
      if (Math.abs(moved) >= 1) postsScroll.scrollTop += moved;
    }
    let note = "";
    if (posts.length === 0 && !answered) note = syncNote.hidden ? "Loading ..." : "";
    // Older pages may still have posts.
    else if (posts.length === 0 && !(more && oldest)) note = "No posts in this channel yet";
    postsNote.hidden = note === "";
    postsNote.replaceChildren(note);
  }

  function drawThread() {
    threadRows.draw(messageItems(thread ? thread.messages : [], threadCtx));
    drawHeader();
  }

  // Newest activity first, as the desktop's NewestFirst.
  function merge(page) {
    const byId = new Map(posts.map((post) => [post.root.id, post]));
    for (const post of page.posts || []) byId.set(post.root.id, post);
    posts = [...byId.values()].sort((a, b) => time(b.last_at) - time(a.last_at));
  }

  const postsPath = (id, limit, before) =>
    channelPath(id, `/posts?limit=${limit}${before ? `&before=${encode(before)}` : ""}`);

  // shortcut: a change by others further back than MAX_PAGE messages shows once the channel is
  // opened again, fetch that one thread if it is ever missed.
  async function fetchNewest(current) {
    const page = await api("GET", postsPath(channelId, olderLoaded ? MAX_PAGE : PAGE));
    if (current !== generation) return false;
    // This page does not reach back to the newest message seen, so some between may be missing:
    // start over from it.
    if (seenTo > 0 && page.more && time(page.oldest) > seenTo) {
      posts = [];
      oldest = null;
      loadingOlder = null;
      olderLoaded = false;
    }
    seenTo = Math.max(seenTo, time(page.newest));
    merge(page);
    if (oldest === null || (page.oldest && time(page.oldest) < time(oldest))) {
      oldest = page.oldest || null;
      more = Boolean(page.more);
    }
    drawPosts();
    return true;
  }

  async function refreshPosts() {
    if (channelId === null) return;
    if (refreshing) {
      again = true;
      return;
    }
    refreshing = true;
    const current = generation;
    const known = synced ? syncedAt : null;
    const asked = latestSync;
    try {
      if (await fetchNewest(current)) {
        // A sync asked for meanwhile will say more.
        covered = asked === latestSync ? known : null;
        markRead();
        fillView();
      }
    } catch (error) {
      app.failed(error);
    } finally {
      refreshing = false;
      if (again) {
        again = false;
        refreshPosts();
      } else {
        syncIfMissed();
      }
    }
  }

  function loadOlder() {
    if (!more || !oldest || channelId === null) return Promise.resolve();
    if (!loadingOlder) {
      const mine = {};
      loadingOlder = mine;
      mine.done = fetchOlder(mine);
    }
    return loadingOlder.done;
  }

  async function fetchOlder(mine) {
    const count = posts.length;
    try {
      // A page may hold only notices, or only posts already shown: go on a few pages for a new one.
      for (let page = 0; page < MAX_EMPTY_PAGES && more && posts.length === count; page++) {
        const from = oldest;
        const answer = await api("GET", postsPath(channelId, PAGE, from));
        // Another channel, or it started over from the newest page.
        if (mine !== loadingOlder) return;
        // A refresh reached further back meanwhile: this page no longer follows it.
        if (oldest !== from) continue;
        merge(answer);
        olderLoaded = true;
        more = Boolean(answer.more) && Boolean(answer.oldest);
        if (answer.oldest) oldest = answer.oldest;
      }
      drawPosts();
    } catch (error) {
      app.failed(error);
    } finally {
      if (loadingOlder === mine) loadingOlder = null;
    }
  }

  const onScreen = () => !main.hidden && document.visibilityState === "visible";

  async function markRead() {
    if (covered === null || tab !== "posts" || channelId === null || !onScreen()) return;
    const found = channelOf(channelId);
    if (!found || !wantsRead(found.channel)) return;
    // `/read` marks all of the channel read, so not while the list knows of something newer than
    // what is shown. After a sync that knew that time, it is of something never shown.
    const listed = time(found.channel.at);
    const newest = posts[0] ? time(posts[0].last_at) : 0;
    if (listed > Math.max(newest + LIST_SLACK_MS, covered)) return;
    const upTo = listed || newest;
    if (upTo === lastRead) return;
    lastRead = upTo;
    const id = channelId;
    try {
      await api("POST", channelPath(id, "/read"));
      refreshTeams();
    } catch (error) {
      lastRead = null;
      app.failed(error);
    }
  }

  // The list knows of a newer message than the posts show: it was missed on the way.
  function syncIfMissed() {
    if (channelId === null || syncing > 0 || refreshing) return;
    const listed = time(channelOf(channelId)?.channel.at);
    const newest = posts[0] ? time(posts[0].last_at) : 0;
    if (listed > newest + LIST_SLACK_MS && listed !== askedAt) syncChannel();
  }

  async function syncChannel() {
    if (channelId === null) return;
    const current = generation;
    const mine = ++latestSync;
    const listed = time(channelOf(channelId)?.channel.at);
    askedAt = listed;
    // Until it is answered nothing is known to be complete, so nothing is marked read.
    synced = false;
    covered = null;
    syncing += 1;
    try {
      const answer = await api("POST", channelPath(channelId, "/sync"));
      if (current !== generation) return;
      answered = true;
      if (mine === latestSync) {
        synced = Boolean(answer && answer.synced);
        offline = !synced;
        if (synced) syncedAt = Math.max(syncedAt, listed);
        syncNote.hidden = true;
      }
    } catch (error) {
      if (current === generation && mine === latestSync) {
        syncNote.hidden = false;
        drawPosts();
      }
      app.failed(error);
      return;
    } finally {
      syncing -= 1;
    }
    await refreshPosts();
  }

  // What the store has at once, then what Teams has.
  async function catchUp(id = channelId) {
    if (id === null || id !== channelId) return;
    refreshOpen();
    await syncChannel();
    refreshThread();
  }

  async function loadChannel(current) {
    drawPosts();
    // The first page tells what the list may know more of.
    syncing += 1;
    try {
      if (!(await fetchNewest(current))) return;
    } catch (error) {
      if (current !== generation) return;
      postsNote.hidden = false;
      postsNote.replaceChildren(
        "Could not load the posts. ",
        tryAgain(() => {
          generation += 1;
          loadChannel(generation);
        }),
      );
      app.failed(error);
      return;
    } finally {
      syncing -= 1;
    }
    await syncChannel();
    fillView();
  }

  // Posts that do not fill the view cannot scroll: ask for older ones until they do. A hidden pane
  // has no height and would never be full, so this waits for the Posts tab.
  async function fillView() {
    const current = generation;
    const short = () =>
      postsScroll.clientHeight > 0 && postsScroll.scrollHeight <= postsScroll.clientHeight + OLDER_THRESHOLD;
    while (current === generation && more && short()) {
      const count = posts.length;
      await loadOlder();
      if (posts.length === count) break;
    }
  }

  async function loadTabs(current) {
    try {
      const answer = await api("GET", channelPath(channelId, "/tabs"));
      if (current !== generation) return;
      tabs = Array.isArray(answer && answer.tabs) ? answer.tabs : [];
      drawHeader();
    } catch (error) {
      app.failed(error);
    }
  }

  function fileRow(file) {
    const name = el("span", "channels-file-name", file.name || "");
    const link = external(file.url) ? el("a", "channels-file-link", name) : el("span", "channels-file-link", name);
    if (external(file.url)) {
      link.href = file.url;
      link.target = "_blank";
      link.rel = "noopener noreferrer";
    }
    return el(
      "div",
      "channels-file",
      icon(file.folder ? "folder" : "description", 20),
      link,
      el("span", "channels-file-meta", listTime(file.modified_at)),
      el("span", "channels-file-meta", file.modified_by || ""),
      el("span", "channels-file-meta", file.folder ? "" : sizeLabel(file.size)),
    );
  }

  async function loadFiles() {
    const current = generation;
    filesBox.replaceChildren(el("div", "channels-note", "Loading ..."));
    try {
      const answer = await api("GET", channelPath(channelId, "/files"));
      if (current !== generation || tab !== "files") return;
      const files = Array.isArray(answer && answer.files) ? answer.files : [];
      const head = el(
        "div",
        "channels-file channels-file-head",
        el("span"),
        el("span", "channels-file-link", "Name"),
        el("span", "channels-file-meta", "Modified"),
        el("span", "channels-file-meta", "Modified By"),
        el("span", "channels-file-meta"),
      );
      filesBox.replaceChildren(
        ...(files.length > 0 ? [head, ...files.map(fileRow)] : [el("div", "channels-note", "This folder is empty.")]),
      );
    } catch (error) {
      if (current !== generation) return;
      filesBox.replaceChildren(el("div", "channels-note", "Couldn't load files. ", tryAgain(() => loadFiles())));
      app.failed(error);
    }
  }

  async function loadThread(toEnd = false) {
    const current = threadGeneration;
    const [id, at] = [channelId, root];
    const page = await api("GET", channelPath(id, `/posts/${encode(at)}`));
    if (current !== threadGeneration) return;
    // Someone reading further up stays there.
    const bottom = threadScroll.scrollHeight - threadScroll.scrollTop - threadScroll.clientHeight < BOTTOM_SLACK;
    const first = thread === null;
    thread = { messages: Array.isArray(page.messages) ? page.messages : [] };
    drawThread();
    updateCard(at, thread.messages);
    if (first || bottom || toEnd) threadScroll.scrollTop = threadScroll.scrollHeight;
  }

  // For a thread shown already: one that is not there yet comes with its sync.
  function refreshThread(toEnd = false) {
    if (tab !== "thread" || channelId === null) return;
    loadThread(toEnd).catch((error) => error.status === 404 || app.failed(error));
  }

  // One card again from its whole thread, however far back it is.
  async function refreshCard(rootId) {
    const current = generation;
    try {
      const page = await api("GET", channelPath(channelId, `/posts/${encode(rootId)}`));
      if (current === generation) updateCard(rootId, page.messages || []);
    } catch (error) {
      app.failed(error);
    }
  }

  function updateCard(rootId, messages) {
    const fresh = new Map(messages.map((message) => [message.id, message]));
    const now = (message) => fresh.get(message.id) || message;
    posts = posts.map((post) =>
      post.root.id === rootId ? { ...post, root: now(post.root), replies: post.replies.map(now) } : post,
    );
    drawPosts();
  }

  async function openThread() {
    const current = ++threadGeneration;
    const [id, at] = [channelId, root];
    thread = null;
    threadRows.forget();
    drawThread();
    replyComposer.setChat(id, `channels:reply:${id}:${at}`);
    try {
      await loadThread();
    } catch (error) {
      // Not stored yet: the sync brings it.
      if (error.status !== 404) app.failed(error);
    }
    try {
      // This sync tells no live change: the thread is fetched again here, and only then.
      const answer = await api("POST", channelPath(id, `/posts/${encode(at)}/sync`));
      if (current !== threadGeneration) return;
      if (answer && answer.synced) await loadThread();
    } catch (error) {
      app.failed(error);
    }
    if (current === threadGeneration && !thread) {
      threadRunway.replaceChildren(el("div", "timeline-problem", "Could not load the messages."));
    }
  }

  function openChannel(id) {
    channelId = id;
    const current = ++generation;
    threadCtx = { chatId: id, message: findMessage, refresh: refreshThread, redraw };
    posts = [];
    more = false;
    oldest = null;
    seenTo = 0;
    synced = false;
    syncedAt = 0;
    covered = null;
    askedAt = 0;
    answered = false;
    offline = false;
    loadingOlder = null;
    olderLoaded = false;
    lastRead = null;
    tabs = [];
    thread = null;
    threadGeneration += 1;
    drawn.clear();
    cards.forget();
    cardsBox.replaceChildren();
    syncNote.hidden = true;
    if (id === null) return;
    boxOpen = hasDraft(id);
    drawBox();
    loadChannel(current);
    loadTabs(current);
  }

  function open([id = null, kind = null, rootId = null]) {
    const nextTab = kind === "files" ? "files" : kind === "post" && rootId ? "thread" : "posts";
    if (id !== channelId) openChannel(id);
    const before = [tab, root];
    tab = nextTab;
    root = nextTab === "thread" ? rootId : null;
    showPanes();
    drawHeader();
    list.draw(channelId);
    if (channelId === null) return;
    if (tab === "files") loadFiles();
    if (tab === "thread" && (before[0] !== "thread" || before[1] !== root || thread === null)) openThread();
    if (tab === "posts") {
      markRead();
      fillView();
    }
  }

  function findMessage(id) {
    const shown = [...(thread ? thread.messages : []), ...posts.flatMap((post) => [post.root, ...post.replies])];
    return shown.find((message) => message.id === id);
  }

  function redraw(id) {
    for (const entry of drawn.values()) entry.forget(id);
    threadRows.forget(id);
    drawPosts();
    if (tab === "thread") drawThread();
  }

  // The open channel changed on the server: its posts, and the thread if one is open.
  function changedSoon() {
    clearTimeout(changeTimer);
    changeTimer = setTimeout(refreshOpen, CHANGE_MS);
  }

  function refreshOpen() {
    if (channelId === null) return;
    refreshPosts();
    refreshThread();
  }

  return {
    list: list.element,
    main,
    open: (parts) => guard(() => open(parts)),
    // Not on the screen: nothing is marked read, nothing is fetched.
    close: () => guard(() => open([])),
    channelId: () => channelId,
    changed: changedSoon,
    // New photos: the faces are drawn again.
    redraw: () => guard(() => channelId !== null && redraw()),
    // Live updates were away: ask Teams again. A live `changed` only fetches, so this cannot loop.
    resync: () =>
      guard(() => void catchUp()),
    // After a new teams list.
    listed() {
      list.draw(channelId);
      if (channelId === null) return;
      drawHeader();
      drawBox();
      markRead();
      if (offline && syncing === 0) {
        syncChannel().then(() => !offline && tab === "thread" && openThread());
      } else {
        syncIfMissed();
      }
    },
  };
}

rail.push({
  id: "teams",
  order: 30,
  label: "Teams",
  icon: "group",
  activeIcon: "group_fill",
  badge: () => anyUnread,
});

views.push({
  id: "teams",
  create() {
    view = createView();
    refreshTeams();
    return view;
  },
});

// `status` comes once the page is up, and again when Teams signs in or out.
live.push({ id: "channels-status", type: "status", handle: () => refreshTeams() });
live.push({
  id: "channels-changed",
  type: "changed",
  handle: ({ chat }) => {
    teamsSoon();
    // Without a chat it may be any of them.
    if (view && (!chat || chat === view.channelId())) view.changed();
  },
});
live.push({
  id: "channels-resync",
  type: "resync",
  handle: () => {
    refreshTeams();
    if (view) view.resync();
  },
});
let photoTimer = null;
live.push({
  id: "channels-photos",
  type: "photos",
  handle: () => {
    // After app.js forgot which photos were missing, which it does once per burst too.
    clearTimeout(photoTimer);
    photoTimer = setTimeout(() => view?.redraw(), CHANGE_MS);
  },
});
