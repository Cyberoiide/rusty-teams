// Signing in to Teams inside the app: a panel shows the server's own login tab, streamed over
// /signin/ws, which opens with the session cookie. Frames are pictures of the Microsoft login and
// keys carry passwords: nothing here is logged or kept, and what the hidden field gets leaves it
// at once.
import { api } from "../../api.js";
import { el } from "../../dom.js";
import { app, handlers, live } from "../../registry.js";
import { dialog } from "../../ui.js";

const DISMISSED_KEY = "rt.signin-dismissed";
const UNAUTHORIZED = 4401;
const RECONNECT_MS = 2000;
// The server drops longer text whole.
const MAX_TEXT_BYTES = 4096;
// A finger that moves less than this taps; further, it scrolls the login.
const TAP_SLOP_PX = 10;
// What the hidden field holds between keys, so a phone's Backspace has something to delete.
const SENTINEL = " ";
// Named keys go as `key` events; Enter carries "\r" so it submits a form, as a real key does.
const NAMED_KEYS = {
  Enter: "\r", Tab: "", Backspace: "", Delete: "", Escape: "",
  ArrowLeft: "", ArrowUp: "", ArrowRight: "", ArrowDown: "", Home: "", End: "",
};
const BUTTONS = { 0: "left", 2: "right" };

let panel = null;

function setDismissed(dismissed) {
  try {
    if (dismissed) localStorage.setItem(DISMISSED_KEY, "1");
    else localStorage.removeItem(DISMISSED_KEY);
  } catch {
    // Private mode: the panel opens again on the next load.
  }
}

function dismissed() {
  try {
    return localStorage.getItem(DISMISSED_KEY) === "1";
  } catch {
    return false;
  }
}

// False in demo mode, which has no browser to sign in with.
async function available() {
  try {
    return (await api("GET", "/api/signin/status")).available === true;
  } catch {
    return false;
  }
}

function openPanel() {
  if (panel) return;
  const status = el("p", "signin-embed-status", "Connecting...");
  status.setAttribute("role", "status");
  const screen = el("img", "signin-embed-screen");
  screen.alt = "The sign-in page";
  screen.draggable = false;
  screen.hidden = true;
  // A phone opens its keyboard only for a focused field; this one is never seen.
  const keys = el("input", "signin-embed-keys");
  keys.type = "text";
  keys.autocomplete = "off";
  keys.spellcheck = false;
  keys.setAttribute("autocapitalize", "off");
  keys.setAttribute("autocorrect", "off");
  keys.setAttribute("aria-label", "Type into the sign-in page");
  keys.value = SENTINEL;
  const stage = el("div", "signin-embed-stage", screen, keys);
  const fallback = el("a", "signin-embed-fallback", "Open the sign-in page");
  fallback.href = "/signin";
  fallback.target = "_blank";
  fallback.rel = "noopener noreferrer";
  const body = el("div", "signin-embed", status, stage, fallback);

  let socket = null;
  let stopped = false;
  let finished = false;
  let retry = null;
  const sizes = new ResizeObserver(() => sendViewport());

  // Ends the stream; `connect` starts it again.
  function pause() {
    clearTimeout(retry);
    const was = socket;
    socket = null;
    was?.close();
    screen.hidden = true;
    screen.removeAttribute("src");
    status.textContent = "Connecting...";
  }

  function stop() {
    stopped = true;
    pause();
    sizes.disconnect();
    document.removeEventListener("visibilitychange", onVisibility);
  }

  // A page in the background keeps no stream: it would hold off the silent repair, and show the
  // live login on a screen nobody looks at.
  let streaming = false;
  function onVisibility() {
    if (!streaming) return;
    if (document.visibilityState === "hidden") pause();
    else if (!socket) connect();
  }
  document.addEventListener("visibilitychange", onVisibility);

  const shown = dialog({
    title: "Sign in to Teams",
    body,
    onClose() {
      stop();
      panel = null;
      // Stays closed until the next sign-out; the notice in the list remains.
      if (!finished) setDismissed(true);
    },
  });
  body.closest("dialog")?.classList.add("signin-embed-dialog");
  panel = {
    finish() {
      finished = true;
      setDismissed(false);
      shown.close();
      location.reload();
    },
  };

  function send(message) {
    if (socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify(message));
  }

  // Cut at a character boundary so the UTF-8 form fits MAX_TEXT_BYTES.
  function sendText(text) {
    const encoder = new TextEncoder();
    let bytes = 0;
    let kept = "";
    for (const character of text) {
      bytes += encoder.encode(character).length;
      if (bytes > MAX_TEXT_BYTES) break;
      kept += character;
    }
    if (kept) send({ type: "text", text: kept });
  }

  function sendKey(event, key, code = key) {
    send({ type: "key", event, key, code, text: event === "down" ? NAMED_KEYS[key] : "" });
  }

  // The server draws the login at the size of a narrow page, so Microsoft serves its phone layout.
  function sendViewport() {
    send({ type: "viewport", width: stage.clientWidth, height: stage.clientHeight });
  }

  function connect() {
    if (stopped || document.visibilityState === "hidden") return;
    const scheme = location.protocol === "https:" ? "wss" : "ws";
    const ws = new WebSocket(`${scheme}://${location.host}/signin/ws`);
    socket = ws;
    ws.onopen = () => sendViewport();
    ws.onmessage = (event) => {
      if (socket !== ws) return;
      const message = JSON.parse(event.data);
      if (message.type === "frame") {
        screen.src = `data:image/jpeg;base64,${message.data}`;
        screen.hidden = false;
        status.textContent = "Sign in below";
      } else if (message.type === "status") {
        if (message.signed_in) return panel?.finish();
        if (message.repairing) {
          screen.hidden = true;
          status.textContent = "Signing in";
        } else if (screen.hidden) status.textContent = "Connecting...";
      }
    };
    ws.onclose = (event) => {
      if (socket !== ws) return;
      socket = null;
      screen.hidden = true;
      screen.removeAttribute("src");
      if (stopped) return;
      if (event.code === UNAUTHORIZED) {
        status.textContent = "This page cannot open the sign-in here. Use the sign-in page.";
        return;
      }
      status.textContent = "Reconnecting...";
      retry = setTimeout(connect, RECONNECT_MS);
    };
  }

  // From the displayed size of the picture to its own pixels.
  function point(x, y) {
    const box = screen.getBoundingClientRect();
    return {
      x: ((x - box.left) * screen.naturalWidth) / box.width,
      y: ((y - box.top) * screen.naturalHeight) / box.height,
    };
  }

  // A mouse clicks and moves as it is. A finger taps, or scrolls the login with the wheel.
  let touch = null;
  screen.addEventListener("pointerdown", (event) => {
    event.preventDefault();
    if (event.pointerType !== "mouse") {
      touch = { id: event.pointerId, x: event.clientX, y: event.clientY, lastX: event.clientX, lastY: event.clientY, moved: false };
      return;
    }
    if (!(event.button in BUTTONS)) return;
    keys.focus({ preventScroll: true });
    send({ type: "mouse", event: "down", ...point(event.clientX, event.clientY), button: BUTTONS[event.button] });
  });
  screen.addEventListener("pointermove", (event) => {
    if (event.pointerType === "mouse") {
      send({ type: "mouse", event: "move", ...point(event.clientX, event.clientY) });
      return;
    }
    if (touch?.id !== event.pointerId) return;
    if (Math.hypot(event.clientX - touch.x, event.clientY - touch.y) > TAP_SLOP_PX) touch.moved = true;
    if (!touch.moved) return;
    const dx = touch.lastX - event.clientX;
    const dy = touch.lastY - event.clientY;
    touch.lastX = event.clientX;
    touch.lastY = event.clientY;
    send({ type: "mouse", event: "wheel", ...point(touch.x, touch.y), dx, dy });
  });
  screen.addEventListener("pointerup", (event) => {
    if (event.pointerType === "mouse") {
      if (!(event.button in BUTTONS)) return;
      event.preventDefault();
      send({ type: "mouse", event: "up", ...point(event.clientX, event.clientY), button: BUTTONS[event.button] });
      return;
    }
    if (touch?.id !== event.pointerId) return;
    const tap = !touch.moved;
    const at = point(touch.x, touch.y);
    touch = null;
    if (!tap) return;
    send({ type: "mouse", event: "down", ...at, button: "left" });
    send({ type: "mouse", event: "up", ...at, button: "left" });
    // Inside the tap itself, or a phone does not open its keyboard.
    keys.focus({ preventScroll: true });
  });
  screen.addEventListener("pointercancel", () => (touch = null));
  screen.addEventListener("contextmenu", (event) => event.preventDefault());
  screen.addEventListener("wheel", (event) => {
    event.preventDefault();
    const unit = event.deltaMode === 1 ? 16 : 1;
    send({ type: "mouse", event: "wheel", ...point(event.clientX, event.clientY), dx: event.deltaX * unit, dy: event.deltaY * unit });
  }, { passive: false });

  function press(key) {
    sendKey("down", key);
    sendKey("up", key);
  }

  // Whatever the field got goes out in order, and the field is emptied before anything else runs.
  // The caret may stand before the placeholder (a phone's space-bar trackpad, Home): where it
  // ends up tells which side the text came in on, and the placeholder is never sent.
  function flush(event) {
    const value = keys.value;
    const caret = keys.selectionStart;
    keys.value = SENTINEL;
    keys.setSelectionRange(SENTINEL.length, SENTINEL.length);
    if (event?.inputType === "deleteContentForward") return press("Delete");
    if (value.length < SENTINEL.length) return press("Backspace");
    const before = caret < value.length;
    if (before && value.endsWith(SENTINEL)) sendText(value.slice(0, -SENTINEL.length));
    else if (!before && value.length > SENTINEL.length && value.startsWith(SENTINEL)) sendText(value.slice(SENTINEL.length));
    // The placeholder was selected and typed over. Unchanged, nothing was typed.
    else if (value !== SENTINEL || (event?.inputType === "insertText" && event.data === value)) sendText(value);
  }
  // While a composition runs, Safari reports Backspace and Enter as key 229: they belong to it.
  keys.addEventListener("keydown", (event) => {
    if (event.isComposing || event.keyCode === 229) return;
    if (!(event.key in NAMED_KEYS)) return;
    event.preventDefault();
    sendKey("down", event.key, event.code || event.key);
  });
  keys.addEventListener("keyup", (event) => {
    if (event.isComposing || event.keyCode === 229) return;
    if (!(event.key in NAMED_KEYS)) return;
    event.preventDefault();
    sendKey("up", event.key, event.code || event.key);
  });
  // A phone's keyboard composes some letters; they go when they are done.
  keys.addEventListener("input", (event) => {
    if (!event.isComposing) flush(event);
  });
  keys.addEventListener("compositionend", () => flush());
  // A pasted password goes in as text.
  keys.addEventListener("paste", (event) => {
    event.preventDefault();
    sendText(event.clipboardData.getData("text"));
  });

  available().then((yes) => {
    if (stopped) return;
    if (!yes) {
      stage.replaceChildren(el("div", "signin-embed-placeholder", "The server's sign-in page shows here."));
      status.textContent = "Signing in is not available in demo mode.";
      fallback.hidden = true;
      return;
    }
    sizes.observe(stage);
    streaming = true;
    connect();
  });
}

// Opens the panel by itself, on a sign-out seen by a page someone looks at.
async function offer() {
  if (panel || dismissed() || document.visibilityState !== "visible" || !(await available())) return;
  if (!panel && app.teamsSignedIn?.() === false) openPanel();
}

handlers.signIn = () => openPanel();

live.push({
  id: "signin-embed",
  type: "status",
  async handle({ data }) {
    if (data.teams_signed_in) {
      setDismissed(false);
      panel?.finish();
      return;
    }
    offer();
  },
});

// Signed out while in the background: offered once it is looked at.
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "visible" && app.teamsSignedIn?.() === false) offer();
});
