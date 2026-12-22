import { api, AuthError } from "./api.js";
import { face } from "./avatar.js";
import { createComposer } from "./composer.js";
import { createConversation } from "./conversation.js";
import { el, icon } from "./dom.js";
import { createSidebar } from "./sidebar.js";

const app = document.getElementById("app");
const LIST_DEBOUNCE_MS = 300;
const STATUS_POLL_MS = 30000;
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
  const label = el("label", null, el("span", null, "Server token"), input);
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
}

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
  let retry = RETRY_MIN_MS;
  let reconnecting = false;
  let listTimer = null;
  let chatTimer = null;
  let statusTimer = null;
  let listLoading = false;
  let listAgain = false;

  const sidebar = createSidebar(status.me);
  const composer = createComposer({
    async send(chatId, text) {
      try {
        await api("POST", `/api/chats/${encodeURIComponent(chatId)}/messages`, { text });
      } catch (error) {
        if (error instanceof AuthError) signedOut();
        throw error;
      }
      conversation.changed();
    },
  });
  const conversation = createConversation({
    chatRow: (id) => sidebar.chat(id),
    composer,
    onRead: (id) => sidebar.markRead(id),
    onError: failed,
  });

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
      conversation.redrawHeader();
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
    sidebar.signedIn(yes);
    clearInterval(statusTimer);
    statusTimer = null;
    if (!yes) statusTimer = setInterval(checkStatus, STATUS_POLL_MS);
  }

  async function checkStatus() {
    try {
      const next = await api("GET", "/api/status");
      if (!stopped && next.teams_signed_in) {
        signedIn(true);
        refreshList();
      }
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

  function connect() {
    if (stopped) return;
    const scheme = location.protocol === "https:" ? "wss" : "ws";
    socket = new WebSocket(`${scheme}://${location.host}/api/live`);
    socket.addEventListener("open", () => {
      // Back after a drop: whatever changed meanwhile was missed.
      if (reconnecting) changed(null);
      reconnecting = false;
      retry = RETRY_MIN_MS;
    });
    socket.addEventListener("message", (event) => {
      let message;
      try {
        message = JSON.parse(event.data);
      } catch {
        return;
      }
      if (message.type === "changed") changed(typeof message.chat === "string" ? message.chat : null);
    });
    socket.addEventListener("close", () => {
      if (stopped) return;
      reconnecting = true;
      const delay = retry;
      retry = Math.min(retry * 2, RETRY_MAX_MS);
      // A refused upgrade may be a lost session: the status call tells.
      setTimeout(async () => {
        if (stopped) return;
        try {
          await api("GET", "/api/status");
        } catch (error) {
          if (error instanceof AuthError) return signedOut();
        }
        connect();
      }, delay);
    });
  }

  function route() {
    const id = routeId();
    // The phone layout shows the list or the chat, never both (app.css, max-width 699px).
    root.classList.toggle("chat-open", id !== null);
    sidebar.select(id);
    conversation.open(id);
  }

  function visible() {
    if (document.visibilityState === "visible") conversation.visible();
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
  document.addEventListener("visibilitychange", visible);
  route();
  refreshList();
  connect();

  return {
    stop() {
      stopped = true;
      clearTimeout(listTimer);
      clearTimeout(chatTimer);
      clearInterval(statusTimer);
      window.removeEventListener("hashchange", route);
      document.removeEventListener("visibilitychange", visible);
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
    else show(el("div", "token-page", el("p", "load-problem", "Could not load Rusty Teams. Reload the page to try again.")));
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
