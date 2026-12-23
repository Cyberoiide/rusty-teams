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

function loadCollapsed() {
  try {
    return new Set(JSON.parse(localStorage.getItem(COLLAPSED_KEY) || "[]"));
  } catch {
    return new Set();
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
      run: set({ level, include_replies: Boolean(now.include_replies) }),
    })),
    null,
    {
      label: "Include thread replies",
      checked: Boolean(now.include_replies),
      run: set({ level: now.level, include_replies: !now.include_replies }),
    },
  ]);
}

function createList() {
  const collapsed = loadCollapsed();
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
    try {
      localStorage.setItem(COLLAPSED_KEY, JSON.stringify([...collapsed]));
    } catch {
      // Private mode: the teams still fold for this visit.
    }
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
  let loadingOlder = null;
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
  let lastRead = null;
  let tabs = [];
  let thread = null;
  let threadGeneration = 0;
  let changeTimer = null;
  let boxOpen = false;
  const subjects = new Map();
  const composers = new Map();
  let ctx = null;

  const header = el("header", "conv-header channels-header");
  const cardsBox = el("div", "channels-cards");
  const cards = keyedChildren(cardsBox);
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
    if (subject.value) subjects.set(channelId, subject.value);
    else subjects.delete(channelId);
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
    onUnsure: () => changedSoon(),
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
        onUnsure: () => changedSoon(),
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

  async function sendPost(id, payload) {
    const said = (subjects.get(id) || "").trim();
    try {
      await api("POST", channelPath(id, "/posts"), { ...payload, subject: said });
    } catch (error) {
      app.failed(error);
      throw error;
    }
    subjects.delete(id);
    if (id === channelId) {
      boxOpen = false;
      drawBox();
      refreshPosts();
    }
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
    if (id === channelId) {
      // Sent, whatever this read says: a failure here must not look like a failed send.
      if (to === root) loadThread(true).catch((error) => app.failed(error));
      refreshPosts();
    }
  }

  function tabLink(id, label, href) {
    const node = el("a", id === tab ? "tab active" : "tab", label);
    node.href = href;
    if (id === tab) node.setAttribute("aria-current", "page");
    return node;
  }

  function drawHeader() {
    if (channelId === null) {
      header.replaceChildren();
      return;
    }
    const found = channelOf(channelId);
    const name = found ? found.channel.name : "";
    if (tab === "thread") {
      const back = el("a", "channels-back", icon("arrow_back", 16), el("span", null, "Back to channel"));
      back.href = channelHref(channelId);
      const title = (thread && thread.subject) || name;
      header.classList.remove("tabbed");
      header.replaceChildren(back, el("div", "title-column", el("div", "conv-title", title)));
      return;
    }
    const back = el("a", "back-link", icon("arrow_back", 24));
    back.href = "#/teams";
    back.setAttribute("aria-label", "Back to teams");
    const others = tabs.filter((entry) => external(entry.url)).map((entry) => {
      const node = el("a", "tab channels-tab-link", entry.name || "", el("span", "channels-arrow", "↗"));
      node.href = entry.url;
      node.target = "_blank";
      node.rel = "noopener noreferrer";
      return node;
    });
    header.classList.add("tabbed");
    header.replaceChildren(
      back,
      el(
        "div",
        "title-column",
        el("div", "conv-title", name),
        el("div", "channels-team-label", found ? found.team.name : ""),
      ),
      el(
        "nav",
        "tabs",
        tabLink("posts", "Posts", channelHref(channelId)),
        tabLink("files", "Files", channelHref(channelId, "/files")),
        ...others,
      ),
    );
  }

  function showPanes() {
    main.classList.toggle("empty", channelId === null);
    postsPane.hidden = tab !== "posts";
    filesPane.hidden = tab !== "files";
    threadPane.hidden = tab !== "thread";
  }

  function card(post) {
    const node = el("article", "channels-card");
    if (post.subject) node.append(el("div", "channels-subject", post.subject));
    const rootBox = el("div", "channels-root");
    keyedChildren(rootBox).draw(messageItems([post.root], ctx));
    node.append(rootBox);
    const hidden = (post.reply_count || 0) - post.replies.length;
    if (hidden > 0) {
      const link = el("a", "channels-more-replies", repliesLabel(hidden, post.hidden_repliers));
      link.href = threadHref(channelId, post.root.id);
      node.append(link);
    }
    if (post.replies.length > 0) {
      const replies = el("div", "channels-replies");
      keyedChildren(replies).draw(messageItems(post.replies, ctx));
      node.append(replies);
    }
    const reply = el("a", "channels-reply", icon("reply", 16), el("span", null, "Reply"));
    reply.href = threadHref(channelId, post.root.id);
    node.append(el("div", "channels-footer", reply));
    return node;
  }

  function drawPosts() {
    cards.draw(posts.map((post) => ({ id: post.root.id, shown: post, build: () => card(post) })));
    // Older pages may still have posts.
    const empty = posts.length === 0 && !(more && oldest);
    postsNote.hidden = !empty;
    if (empty) postsNote.replaceChildren("No posts in this channel yet");
  }

  function drawThread() {
    threadRows.draw(messageItems(thread ? thread.messages : [], ctx));
    drawHeader();
  }

  // Newest activity first, as the desktop's NewestFirst.
  function merge(page) {
    const byId = new Map(posts.map((post) => [post.root.id, post]));
    for (const post of page.posts || []) byId.set(post.root.id, post);
    posts = [...byId.values()].sort((a, b) => time(b.last_at) - time(a.last_at));
  }

  const postsPath = (id, before) =>
    channelPath(id, `/posts?limit=${PAGE}${before ? `&before=${encode(before)}` : ""}`);

  // shortcut: a post deleted further back than the newest page stays until the channel is opened
  // again; drop roots the server no longer has if that is ever missed.
  async function fetchNewest(current) {
    const page = await api("GET", postsPath(channelId));
    if (current !== generation) return false;
    // This page does not reach back to the newest message seen, so some between may be missing:
    // start over from it.
    if (seenTo > 0 && page.more && time(page.oldest) > seenTo) {
      posts = [];
      oldest = null;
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
    try {
      if (await fetchNewest(current)) {
        covered = known;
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
      }
    }
  }

  function loadOlder() {
    if (!more || !oldest || channelId === null) return Promise.resolve();
    if (loadingOlder?.generation !== generation) loadingOlder = { generation, done: fetchOlder() };
    return loadingOlder.done;
  }

  async function fetchOlder() {
    const current = generation;
    const count = posts.length;
    try {
      // A page may hold only notices, or only posts already shown: go on a few pages for a new one.
      for (let page = 0; page < MAX_EMPTY_PAGES && more && posts.length === count; page++) {
        const answer = await api("GET", postsPath(channelId, oldest));
        if (current !== generation) return;
        merge(answer);
        more = Boolean(answer.more) && Boolean(answer.oldest);
        if (answer.oldest) oldest = answer.oldest;
      }
      drawPosts();
    } catch (error) {
      app.failed(error);
    } finally {
      if (loadingOlder?.generation === current) loadingOlder = null;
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
    if (listed > Math.max(newest + LIST_SLACK_MS, covered)) {
      if (askedAt !== listed) {
        askedAt = listed;
        syncChannel();
      }
      return;
    }
    const upTo = Math.max(listed, newest);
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

  async function syncChannel() {
    if (channelId === null) return;
    const current = generation;
    const listed = time(channelOf(channelId)?.channel.at);
    try {
      const answer = await api("POST", channelPath(channelId, "/sync"));
      if (current !== generation) return;
      synced = Boolean(answer && answer.synced);
      if (synced) syncedAt = Math.max(syncedAt, listed);
      syncNote.hidden = true;
    } catch (error) {
      if (current === generation) syncNote.hidden = false;
      app.failed(error);
      return;
    }
    await refreshPosts();
  }

  async function loadChannel(current) {
    postsNote.hidden = true;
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
    thread = { subject: page.subject || null, messages: Array.isArray(page.messages) ? page.messages : [] };
    drawThread();
    if (first || bottom || toEnd) threadScroll.scrollTop = threadScroll.scrollHeight;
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
    ctx = { chatId: id, message: findMessage, refresh: changedSoon, redraw };
    posts = [];
    more = false;
    oldest = null;
    seenTo = 0;
    synced = false;
    syncedAt = 0;
    covered = null;
    askedAt = 0;
    lastRead = null;
    tabs = [];
    thread = null;
    threadGeneration += 1;
    cards.forget();
    cardsBox.replaceChildren();
    syncNote.hidden = true;
    if (id === null) return;
    boxOpen = Boolean(subjects.get(id) || composerFor(id).input.value);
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
    for (const post of posts) {
      const found = [post.root, ...post.replies].find((message) => message.id === id);
      if (found) return found;
    }
    return thread ? thread.messages.find((message) => message.id === id) : undefined;
  }

  function redraw(id) {
    const post = posts.find((entry) => [entry.root, ...entry.replies].some((message) => message.id === id));
    if (post || id === undefined) cards.forget(post && post.root.id);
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
    if (tab === "thread") loadThread().catch((error) => error.status === 404 || app.failed(error));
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
      guard(() => {
        refreshOpen();
        syncChannel();
      }),
    // After a new teams list.
    listed() {
      list.draw(channelId);
      if (channelId === null) return;
      drawHeader();
      drawBox();
      markRead();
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
    if (view && chat && chat === view.channelId()) view.changed();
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
