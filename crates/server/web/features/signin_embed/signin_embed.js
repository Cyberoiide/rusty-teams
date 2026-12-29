// Signing in to Teams inside the app. The server first tries to sign in by itself; only when
// Microsoft asks for the user does the panel show that login page and the number for the
// Authenticator app, both sent over /signin/ws, which opens with the session cookie. It opens from
// the notice in the list, never by itself. Frames are pictures of the Microsoft login and keys carry
// passwords: nothing here is logged or kept, and what the hidden field gets leaves it at once.
import { api } from "../../api.js";
import { el } from "../../dom.js";
import { handlers, live } from "../../registry.js";
import { dialog } from "../../ui.js";

const UNAUTHORIZED = 4401;
const RECONNECT_MS = 2000;
const SLOW_MS = 60_000;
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
  const status = el("p", "signin-embed-status");
  const detail = el("p", "signin-embed-detail");
  const number = el("p", "signin-embed-number");
  number.hidden = true;
  const words = el("div", null, status, detail, number);
  words.setAttribute("role", "status");
  const screen = el("img", "signin-embed-screen");
  screen.alt = "The sign-in page";
  screen.draggable = false;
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
  fallback.hidden = true;
  const body = el("div", "signin-embed", words, stage, fallback);

  let socket = null;
  let stopped = false;
  let retry = null;
  let slow = null;
  const sizes = new ResizeObserver(() => sendViewport());

  function say(title, text = "") {
    status.textContent = title;
    detail.textContent = text;
  }

  function hideLogin() {
    clearTimeout(slow);
    slow = null;
    stage.hidden = true;
    screen.removeAttribute("src");
    showNumber("");
  }

  // What the login page on the screen asks for.
  function describe() {
    if (stage.hidden) return;
    if (number.textContent) {
      say("Enter this number in your Authenticator app", "Microsoft has sent a request to your phone.");
      return;
    }
    say(
      "Microsoft asks you to sign in",
      "This is the sign-in page of Microsoft or your organization. The number for your Authenticator app shows here. If no request reaches your phone, choose \"Use an app instead\" on the page or type your password.",
    );
  }

  function showNumber(text) {
    // Without the login page yet: the next status brings it again.
    if (number.textContent === text || (text && stage.hidden)) return;
    number.textContent = text;
    number.hidden = !text;
    describe();
  }

  // The server signs in by itself: there is no page to show.
  function wait() {
    if (slow) return;
    hideLogin();
    say("Signing in...", "Asking Microsoft. If the server can do it on its own, you need to do nothing.");
    slow = setTimeout(() => {
      say("Still signing in...", "Microsoft has not answered yet. The server keeps trying: you can close this and come back.");
    }, SLOW_MS);
  }

  function showLogin(data) {
    screen.src = `data:image/jpeg;base64,${data}`;
    if (!stage.hidden) return;
    clearTimeout(slow);
    slow = null;
    stage.hidden = false;
    describe();
  }

  // Ends the stream; `connect` starts it again.
  function pause() {
    clearTimeout(retry);
    const was = socket;
    socket = null;
    was?.close();
    hideLogin();
    say("Connecting...");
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
    },
  });
  body.closest("dialog")?.classList.add("signin-embed-dialog");
  panel = {
    finish() {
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
    if (stage.hidden) return;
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
      fallback.hidden = true;
      if (message.type === "frame") {
        showLogin(message.data);
      } else if (message.type === "status") {
        if (message.signed_in) return panel?.finish();
        if (message.repairing) wait();
        else showNumber(message.number || "");
      }
    };
    ws.onclose = (event) => {
      if (socket !== ws) return;
      socket = null;
      if (stopped) return;
      hideLogin();
      if (event.code === UNAUTHORIZED) {
        say("This page cannot open the sign-in here", "Use the sign-in page.");
        fallback.hidden = false;
        return;
      }
      say("Reconnecting...", "The server cannot be reached.");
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

  hideLogin();
  say("Connecting...");
  available().then((yes) => {
    if (stopped) return;
    if (!yes) {
      stage.replaceChildren(el("div", "signin-embed-placeholder", "The server's sign-in page shows here."));
      stage.hidden = false;
      say("Signing in is not available in demo mode.");
      return;
    }
    sizes.observe(stage);
    streaming = true;
    connect();
  });
}

handlers.signIn = () => openPanel();

live.push({
  id: "signin-embed",
  type: "status",
  handle({ data }) {
    if (data.teams_signed_in) panel?.finish();
  },
});
