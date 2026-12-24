// The page around the views: the token form, the rail, the address (`#/<view>/…`), live updates.
import "./features.js";
import { api, AuthError, reload, whenLoginStuck } from "./api.js";
import { face, forgetMissing } from "./avatar.js";
import { createComposer } from "./composer.js";
import { createConversation } from "./conversation.js";
import { el, icon, keyedChildren } from "./dom.js";
import { accountMenu, app, guard, handlers, live, rail, settings, shortcuts, shown, views } from "./registry.js";
import { createSidebar } from "./sidebar.js";
import { closeOverlays, menu } from "./ui.js";

const page = document.getElementById("app");
const TITLE_AVATAR_SIZE = 28;
const LIST_AVATAR_SIZE = 32;
const LIST_DEBOUNCE_MS = 300;
// The first chats of the list are fetched ahead, once the list is drawn.
const WARM_CHATS = 3;
const STATUS_POLL_MS = 30000;
// PING_EVERY in src/web/live.rs. A socket silent for two of them is dead, whatever it says.
const PING_MS = 25000;
const SILENT_MS = 2 * PING_MS;
// `visibilitychange` and `pageshow` tell of one return.
const RESUME_ONCE_MS = 1000;
const RETRY_MIN_MS = 1000;
const RETRY_MAX_MS = 30000;
// The visible part this much shorter than the layout viewport means the keyboard is open.
const KEYBOARD_MIN_PX = 120;

let shell = null;

function show(...nodes) {
  page.replaceChildren(...nodes);
}

// The token goes to the server once and is never kept here: the cookie is the session.
function tokenForm() {
  const form = el("form", "token-form");
  const input = el("input");
  input.type = "password";
  input.name = "token";
  input.autocomplete = "current-password";
  input.required = true;
  const label = el("label", null, el("span", null, "Web token"), input);
  const button = el("button", null, "Connect");
  button.type = "submit";
  const message = el("p", "token-problem", "");
  const logo = el("img", "logo");
  logo.src = "/icon.png";
  logo.alt = "";
  form.append(el("div", "token-title", logo, "Rusty Teams"), label, button, message);
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    button.disabled = true;
    try {
      await api("POST", "/api/session", { token: input.value });
      input.value = "";
      await load();
    } catch (error) {
      message.textContent = error instanceof AuthError ? "Wrong token." : "Could not connect.";
      button.disabled = false;
    }
  });
  return form;
}

function signedOut() {
  if (shell) shell.stop();
  shell = null;
  closeOverlays();
  const form = tokenForm();
  show(el("div", "token-page", form));
  form.querySelector("input").focus();
}

// Every failed call ends here: a lost session shows the token form, the rest is logged.
function failed(error) {
  if (error instanceof AuthError) signedOut();
  else console.warn(error && error.message);
  // Teams signed out since: the notice above the list says so.
  if (error && error.code === "teams not signed in" && shell) shell.checkStatus();
}

function reloadButton() {
  const button = el("button", "notice-action", "Reload");
  button.type = "button";
  button.addEventListener("click", reload);
  return button;
}

const loginNotice = el("div", "login-notice", "Your login has expired. ", reloadButton());
loginNotice.setAttribute("role", "alert");
whenLoginStuck((yes) => {
  if (yes) document.body.append(loginNotice);
  else loginNotice.remove();
});

rail.push({ id: "chat", order: 20, label: "Chat", icon: "chat_bubble", activeIcon: "chat_bubble_fill" });
views.push({ id: "settings", create: settingsView });

function openAccountMenu(anchor) {
  const items = shown(accountMenu).map((item) => ({
    ...item,
    node: item.node && ((close) => item.node(close)),
    run: () => item.run(anchor),
  }));
  if (settings.length > 0) {
    items.push({ label: "Settings", icon: "settings", run: () => void (location.hash = "#/settings") });
  }
  menu(anchor, items);
}

// The signed-in user, a button once a feature has something for its menu.
function ownAvatar(me, size) {
  if (!me) return null;
  const opens = accountMenu.length + settings.length > 0;
  const node = el(opens ? "button" : "span", "own-avatar", face(me.id, me.name, size));
  if (opens) {
    node.type = "button";
    node.setAttribute("aria-label", "Account and settings");
    node.addEventListener("click", () => openAccountMenu(node));
  }
  return node;
}

function titleBar(me) {
  const logo = el("img", "logo");
  logo.src = "/icon.png";
  logo.alt = "";
  const opens = handlers.openSearch !== null;
  const search = el(
    opens ? "button" : "div",
    "title-search",
    icon("search", 14),
    el("span", null, "Search chats, people and channels"),
  );
  if (opens) {
    search.type = "button";
    search.addEventListener("click", () => handlers.openSearch());
  } else {
    search.setAttribute("aria-disabled", "true");
    search.title = "Search comes later";
  }
  return el(
    "header",
    "title-bar",
    el("div", "title-lead", logo, el("span", "app-name", "Rusty Teams")),
    search,
    el("div", "title-trail", ownAvatar(me, TITLE_AVATAR_SIZE)),
  );
}

function settingsView() {
  const back = el("a", "back-link", icon("arrow_back", 24));
  back.href = "#/";
  back.setAttribute("aria-label", "Back to chats");
  const main = el(
    "main",
    "island settings",
    el("header", "page-header", back, el("h1", "page-title", "Settings")),
    el(
      "div",
      "settings-sections",
      ...shown(settings).map((section) =>
        el("section", "settings-section", el("h2", "settings-title", section.title), section.create()),
      ),
    ),
  );
  return { main, open() {} };
}

// The parts of `#/<view>/<part>/…`; `#/` is the chat list.
function readRoute() {
  try {
    const [id, ...parts] = location.hash.replace(/^#\/?/, "").split("/").map(decodeURIComponent);
    return { id: id || "chat", parts: parts.filter(Boolean) };
  } catch {
    return { id: "chat", parts: [] };
  }
}

// "mod+k": Ctrl or Cmd, then Alt, then Shift, then the key.
function keysOf(event) {
  const held = [event.ctrlKey || event.metaKey ? "mod" : "", event.altKey ? "alt" : "", event.shiftKey ? "shift" : ""];
  return [...held, event.key.toLowerCase()].filter(Boolean).join("+");
}

// Without Ctrl or Cmd a key belongs to the text being typed, and to an open dialog in any case.
function onShortcut(event) {
  if (event.defaultPrevented || event.isComposing || document.querySelector("dialog[open]")) return;
  const typing = event.target.closest?.("input, textarea, select, [contenteditable]");
  if (typing && !event.ctrlKey && !event.metaKey) return;
  const keys = keysOf(event);
  const found = shown(shortcuts).find((shortcut) => shortcut.keys === keys);
  if (!found) return;
  event.preventDefault();
  found.run();
}

// `firstList`: the chat list asked for together with the status, for the first draw.
function createShell(status, firstList = null) {
  let stopped = false;
  let socket = null;
  let heardAt = 0;
  let resumedAt = Date.now();
  let retryTimer = null;
  let retry = RETRY_MIN_MS;
  let reconnecting = false;
  let listTimer = null;
  let chatTimer = null;
  let photoTimer = null;
  let statusTimer = null;
  let teamsSignedIn = status.teams_signed_in;
  let listLoading = false;
  let listAgain = false;
  let warmed = false;

  const sidebar = createSidebar(ownAvatar(status.me, LIST_AVATAR_SIZE));
  const composer = createComposer({
    async send(chatId, payload) {
      // Shown at once; the composer keeps the text of one that fails.
      if (payload.text.trim()) conversation.sending(chatId, payload.id, payload.text, status.me);
      let answer;
      try {
        answer = await api("POST", `/api/chats/${encodeURIComponent(chatId)}/messages`, payload);
      } catch (error) {
        conversation.failed(chatId, payload.id);
        failed(error);
        throw error;
      }
      if (answer?.id) conversation.sent(chatId, payload.id, answer.id);
      else conversation.failed(chatId, payload.id);
      // Not only the own message: others may have written while live updates were down.
      catchUp(chatId);
    },
    // The chat shows whether it was sent.
    onUnsure: catchUp,
  });
  const conversation = createConversation({
    chatRow: (id) => sidebar.chat(id),
    composer,
    onRead: (id) => sidebar.markRead(id),
    onError: failed,
  });

  function catchUp(chatId) {
    if (!stopped && chatId === conversation.current()) conversation.catchUp();
  }

  async function refreshList() {
    if (listLoading) {
      listAgain = true;
      return;
    }
    listLoading = true;
    try {
      const early = firstList;
      firstList = null;
      const data = await (early || api("GET", "/api/sidebar"));
      if (stopped) return;
      sidebar.render(data.sections, conversation.current());
      conversation.listed();
      if (!warmed && sidebar.chats().length > 0) {
        warmed = true;
        for (const { id } of sidebar.chats().slice(0, WARM_CHATS)) conversation.prefetch(id);
      }
    } catch (error) {
      failed(error);
    } finally {
      listLoading = false;
      if (listAgain && !stopped) {
        listAgain = false;
        refreshList();
      }
    }
  }

  // To the features: what the server sent, and what the page knows itself.
  function tell(message) {
    for (const entry of live) if (entry.type === message.type) guard(() => entry.handle(message));
  }

  function signedIn(yes) {
    teamsSignedIn = yes;
    sidebar.signedIn(yes);
    tell({ type: "status", data: { teams_signed_in: yes } });
    clearInterval(statusTimer);
    statusTimer = null;
    if (!yes) statusTimer = setInterval(checkStatus, STATUS_POLL_MS);
  }

  async function checkStatus() {
    try {
      const next = await api("GET", "/api/status");
      if (stopped || next.teams_signed_in === teamsSignedIn) return;
      signedIn(next.teams_signed_in);
      refreshList();
    } catch (error) {
      failed(error);
    }
  }

  // Several changes arrive per send: one list fetch and one chat fetch per burst.
  function changed(chat) {
    clearTimeout(listTimer);
    listTimer = setTimeout(refreshList, LIST_DEBOUNCE_MS);
    if (chat === null || chat === conversation.current()) {
      clearTimeout(chatTimer);
      chatTimer = setTimeout(() => conversation.refresh(), LIST_DEBOUNCE_MS);
    }
  }

  // What is drawn did not change, but how it looks did: photos, the time format.
  function redraw() {
    sidebar.redraw();
    conversation.redraw();
  }

  // One per burst: the server fetches photos in batches.
  function photosChanged() {
    clearTimeout(photoTimer);
    photoTimer = setTimeout(() => {
      forgetMissing();
      redraw();
      for (const own of root.querySelectorAll(".own-avatar")) {
        own.replaceChildren(face(status.me.id, status.me.name, parseInt(own.firstChild.style.width, 10)));
      }
    }, LIST_DEBOUNCE_MS);
  }

  function connect() {
    if (stopped) return;
    clearTimeout(retryTimer);
    const scheme = location.protocol === "https:" ? "wss" : "ws";
    const ws = new WebSocket(`${scheme}://${location.host}/api/live`);
    socket = ws;
    heardAt = Date.now();
    ws.addEventListener("open", () => {
      heardAt = Date.now();
      // Back after a drop: whatever changed meanwhile was missed.
      if (reconnecting) {
        changed(null);
        tell({ type: "resync" });
      } else {
        tell({ type: "connected" });
      }
      reconnecting = false;
      retry = RETRY_MIN_MS;
    });
    ws.addEventListener("message", (event) => {
      heardAt = Date.now();
      let message;
      try {
        message = JSON.parse(event.data);
      } catch {
        return;
      }
      if (message.type === "changed") changed(typeof message.chat === "string" ? message.chat : null);
      if (message.type === "photos") photosChanged();
      tell(message);
    });
    ws.addEventListener("close", () => {
      if (stopped || socket !== ws) return;
      socket = null;
      reconnecting = true;
      const delay = retry;
      retry = Math.min(retry * 2, RETRY_MAX_MS);
      // A refused upgrade may be a lost session or an expired login: the status call tells.
      retryTimer = setTimeout(async () => {
        if (stopped) return;
        try {
          await api("GET", "/api/status");
        } catch (error) {
          if (error instanceof AuthError) return signedOut();
        }
        // The page may have come back and connected meanwhile.
        if (socket === null) connect();
      }, delay);
    });
  }

  function replaceDeadSocket() {
    if (socket !== null && Date.now() - heardAt <= SILENT_MS) return;
    reconnecting = true;
    const dead = socket;
    connect();
    if (dead) dead.close();
  }

  // A phone stops the page in the background, and what happened meanwhile never reached it.
  function resume() {
    if (document.visibilityState !== "visible" || Date.now() - resumedAt < RESUME_ONCE_MS) return;
    resumedAt = Date.now();
    retry = RETRY_MIN_MS;
    checkStatus();
    refreshList();
    conversation.catchUp();
    tell({ type: "resync" });
    replaceDeadSocket();
  }

  // Also while the page stays open, as when a phone changes networks.
  const watchdog = setInterval(() => {
    if (socket !== null) replaceDeadSocket();
  }, PING_MS);

  const railBar = el("nav", "rail");
  const tabBar = el("nav", "tab-bar");
  const railItems = [railBar, tabBar].map(keyedChildren);
  const lists = el("div", "list-group", railBar);
  const islands = el("div", "islands", lists);
  const root = el("div", "shell", titleBar(status.me), islands, tabBar);

  // The views opened so far, by id. `list` is the pane beside the rail, `main` the one that fills
  // the rest; either may be missing.
  const opened = new Map();
  let current = null;

  function viewOf(id) {
    const known = opened.get(id);
    if (known) return known;
    const entry = views.find((found) => found.id === id);
    return entry ? addView(id, entry.create()) : viewOf("chat");
  }

  function addView(id, view) {
    if (view.list) lists.append(view.list);
    if (view.main) islands.append(view.main);
    opened.set(id, { ...view, id });
    showPanes(opened.get(id), false);
    return opened.get(id);
  }

  function showPanes(view, yes) {
    for (const pane of [view.list, view.main]) if (pane) pane.hidden = !yes;
  }

  function railItem(item, active, badge) {
    const node = el(
      "a",
      active ? "rail-item active" : "rail-item",
      icon((active && item.activeIcon) || item.icon, 20),
      el("span", "rail-label", item.label),
      badge ? el("span", badge === true ? "rail-dot" : "rail-badge", badge === true ? null : String(badge)) : null,
    );
    node.href = item.id === "chat" ? "#/" : `#/${item.id}`;
    if (active) node.setAttribute("aria-current", "page");
    return node;
  }

  // The rail, and the same items at the bottom of a narrow window, where the rail folds away.
  function drawRail() {
    const items = shown(rail).map((item) => {
      const active = item.id === current.id;
      const badge = (item.badge && item.badge()) || 0;
      return { id: item.id, shown: [active, badge], build: () => railItem(item, active, badge) };
    });
    for (const bar of railItems) bar.draw(items);
    root.classList.toggle("tabbed", items.length > 1);
  }

  function route() {
    const { id, parts } = readRoute();
    closeOverlays();
    const next = viewOf(id);
    if (current !== next) {
      if (current) {
        if (current.close) current.close();
        showPanes(current, false);
      }
      showPanes(next, true);
      current = next;
    }
    // The phone layout shows the list or the other pane, never both (app.css, max-width 699px).
    root.classList.toggle("chat-open", !next.list || parts.length > 0);
    // Something is open inside the view: the way out is back, not the tab bar.
    root.classList.toggle("inside", parts.length > 0);
    drawRail();
    next.open(parts);
  }

  // A mouse pressed on a row, or a pointer resting on it: its messages are on their way before the
  // click. A pointer only passing over rows, or a finger starting a scroll, asks for nothing.
  const HOVER_MS = 100;
  let hovered = null;
  const rowId = (event) => {
    const href = event.target.closest?.(".chat-row")?.getAttribute("href") || "";
    const [, id] = /^#\/chat\/([^/]+)$/.exec(href) || [];
    return id ? decodeURIComponent(id) : null;
  };
  sidebar.element.addEventListener(
    "pointerdown",
    (event) => {
      const id = event.pointerType === "mouse" && rowId(event);
      if (id) conversation.prefetch(id);
    },
    { passive: true },
  );
  sidebar.element.addEventListener(
    "pointerover",
    (event) => {
      clearTimeout(hovered);
      const id = rowId(event);
      if (id) hovered = setTimeout(() => conversation.prefetch(id), HOVER_MS);
    },
    { passive: true },
  );
  for (const type of ["pointerleave", "pointercancel"]) {
    sidebar.element.addEventListener(type, () => clearTimeout(hovered), { passive: true });
  }

  const showChat = (id, messageId) => {
    sidebar.select(id);
    conversation.open(id, messageId);
  };
  addView("chat", {
    list: sidebar.element,
    main: conversation.element,
    open: ([id = null, messageId = null]) => showChat(id, messageId),
    // A chat that is not on the screen is not marked read.
    close: () => showChat(null, null),
  });
  Object.assign(app, {
    me: status.me,
    root,
    islands,
    conversation,
    composer,
    chat: (id) => sidebar.chat(id),
    chats: () => sidebar.chats(),
    refreshList,
    drawRail,
    redraw,
    failed,
    teamsSignedIn: () => teamsSignedIn,
  });

  show(root);
  signedIn(status.teams_signed_in);
  window.addEventListener("hashchange", route);
  window.addEventListener("keydown", onShortcut);
  document.addEventListener("visibilitychange", resume);
  window.addEventListener("pageshow", resume);
  route();
  refreshList();
  connect();

  return {
    checkStatus,
    stop() {
      stopped = true;
      clearInterval(watchdog);
      clearTimeout(retryTimer);
      clearTimeout(photoTimer);
      clearTimeout(listTimer);
      clearTimeout(chatTimer);
      clearInterval(statusTimer);
      window.removeEventListener("hashchange", route);
      window.removeEventListener("keydown", onShortcut);
      document.removeEventListener("visibilitychange", resume);
      window.removeEventListener("pageshow", resume);
      if (socket) socket.close();
    },
  };
}

async function load() {
  // Not one after the other: on a phone each is a round trip. Signed out, both fail alike.
  const list = api("GET", "/api/sidebar");
  list.catch(() => {});
  try {
    const status = await api("GET", "/api/status");
    if (shell) shell.stop();
    shell = createShell(status, list);
  } catch (error) {
    if (error instanceof AuthError) signedOut();
    else show(el("div", "token-page", el("p", "load-problem", "Could not load Rusty Teams. ", reloadButton())));
  }
}

// iOS keeps the layout viewport when the keyboard opens and pans over it. The phone layout sizes
// the page to the visible part (--view-height, --view-top in app.css), so the composer stays
// above the keyboard; the timeline's ResizeObserver then keeps the newest message in view.
function followViewport() {
  const view = window.visualViewport;
  if (!view) return;
  const root = document.documentElement;
  const fit = () => {
    // Pinch zoom also shrinks the visual viewport: leave the page as it is then.
    if (Math.abs(view.scale - 1) > 0.01) return;
    root.style.setProperty("--view-height", `${view.height}px`);
    root.style.setProperty("--view-top", `${view.offsetTop}px`);
    root.classList.toggle("keyboard", root.clientHeight - view.height > KEYBOARD_MIN_PX);
  };
  view.addEventListener("resize", fit);
  view.addEventListener("scroll", fit);
  fit();
}

followViewport();
load();
