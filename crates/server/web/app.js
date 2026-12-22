import { api, AuthError, reload, whenLoginStuck } from "./api.js";
import { face, forgetMissing } from "./avatar.js";
import { createComposer } from "./composer.js";
import { createConversation } from "./conversation.js";
import { el, icon } from "./dom.js";
import { createSidebar } from "./sidebar.js";

const app = document.getElementById("app");
const LIST_DEBOUNCE_MS = 300;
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
  app.replaceChildren(...nodes);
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

// Names a send: browsers repeat a request when its connection breaks, and the server then knows it.
// Not `crypto.randomUUID`, which plain http, as on the mesh address, does not have.
function sendId() {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, "0")).join("");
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

function titleBar(me) {
  const logo = el("img", "logo");
  logo.src = "/icon.png";
  logo.alt = "";
  const search = el("div", "title-search", icon("search", 14), el("span", null, "Search chats, people and channels"));
  search.setAttribute("aria-disabled", "true");
  search.title = "Search comes later";
  return el(
    "header",
    "title-bar",
    el("div", "title-lead", logo, el("span", "app-name", "Rusty Teams")),
    search,
    el("div", "title-trail", me ? el("span", "own-avatar", face(me.id, me.name, 28)) : null),
  );
}

function rail() {
  const chat = el("a", "rail-item active", icon("chat_bubble_fill", 20), el("span", "rail-label", "Chat"));
  chat.href = "#/";
  chat.setAttribute("aria-current", "page");
  return el("nav", "rail", chat);
}

function routeId() {
  const match = /^#\/chat\/(.+)$/.exec(location.hash);
  if (!match) return null;
  try {
    return decodeURIComponent(match[1]);
  } catch {
    return null;
  }
}

function createShell(status) {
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

  const sidebar = createSidebar(status.me);
  const composer = createComposer({
    async send(chatId, text) {
      try {
        await api("POST", `/api/chats/${encodeURIComponent(chatId)}/messages`, { text, id: sendId() });
      } catch (error) {
        failed(error);
        throw error;
      }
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
      const data = await api("GET", "/api/sidebar");
      if (stopped) return;
      sidebar.render(data.sections, conversation.current());
      conversation.listed();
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

  function signedIn(yes) {
    teamsSignedIn = yes;
    sidebar.signedIn(yes);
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
      chatTimer = setTimeout(() => conversation.changed(), LIST_DEBOUNCE_MS);
    }
  }

  // One per burst: the server fetches photos in batches.
  function photosChanged() {
    clearTimeout(photoTimer);
    photoTimer = setTimeout(() => {
      forgetMissing();
      sidebar.redraw();
      conversation.redraw();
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
      if (reconnecting) changed(null);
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
    replaceDeadSocket();
  }

  // Also while the page stays open, as when a phone changes networks.
  const watchdog = setInterval(() => {
    if (socket !== null) replaceDeadSocket();
  }, PING_MS);

  function route() {
    const id = routeId();
    // The phone layout shows the list or the chat, never both (app.css, max-width 699px).
    root.classList.toggle("chat-open", id !== null);
    sidebar.select(id);
    conversation.open(id);
  }

  const root = el(
    "div",
    "shell",
    titleBar(status.me),
    el("div", "islands", el("div", "list-group", rail(), sidebar.element), conversation.element),
  );
  show(root);
  signedIn(status.teams_signed_in);
  window.addEventListener("hashchange", route);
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
      document.removeEventListener("visibilitychange", resume);
      window.removeEventListener("pageshow", resume);
      if (socket) socket.close();
    },
  };
}

async function load() {
  try {
    const status = await api("GET", "/api/status");
    if (shell) shell.stop();
    shell = createShell(status);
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
