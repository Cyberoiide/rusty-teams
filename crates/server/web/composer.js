// The message box (crates/app/src/views/composer.rs): "Type a message", the send button.
// Enter sends, Shift+Enter starts a new line; on a touch screen, which has no Shift+Enter, Return
// starts a new line and the send button sends. Drafts stay per chat until the tab is closed, also
// when the page is loaded again. Features add buttons, parts and hooks (registry.js), and put the
// box in a mode, such as a reply or an edit.
import { sendId } from "./api.js";
import { el, icon } from "./dom.js";
import { composerButtons, composerHooks, composerParts, shown } from "./registry.js";

const MAX_CHARS = 28000;
const LINE_HEIGHT = 20;
const MAX_ROWS = 8;
const TOUCH = window.matchMedia("(pointer: coarse)");
const KEPT_KEY = "rt.drafts";
const NOT_SENT = "Not sent. Try again.";
const SIGNED_OUT = "Not sent: Teams is not signed in.";
const MAYBE_SENT = "This may have been sent. Check the chat before sending again. ";
// The server's error codes that say the message went nowhere (web/api.rs, send_message).
const NOT_SENT_CODES = new Set(["not sent", "teams not signed in", "text", "id"]);

function loadKept() {
  try {
    const kept = JSON.parse(sessionStorage.getItem(KEPT_KEY) || "{}");
    return { drafts: new Map(kept.drafts), unsure: new Map(kept.unsure) };
  } catch {
    return { drafts: new Map(), unsure: new Map() };
  }
}

// Shared by every composer of this page: signing in again makes a new one. All are per draft key,
// which is the chat, or the channel and thread. `unsure` is the text of a send without a clear
// answer. It is filled when a send starts, so a page the phone throws away meanwhile still knows
// about it. The next send there replaces it.
const { drafts, unsure } = loadKept();
// Why the last message was not sent.
const problems = new Map();
// What the box does instead of sending: see `setMode`. An edit keeps its `text` here, the draft of
// the chat waits.
const modes = new Map();

function keep() {
  try {
    sessionStorage.setItem(KEPT_KEY, JSON.stringify({ drafts: [...drafts], unsure: [...unsure] }));
  } catch {
    // Private mode: the drafts live as long as the page.
  }
}

function setDraft(id, text) {
  if (text) drafts.set(id, text);
  else drafts.delete(id);
  keep();
}

// Before what was typed since, which stays.
function putBack(id, text) {
  const typed = drafts.get(id);
  setDraft(id, typed ? `${text}\n${typed}` : text);
}

// True only when the server or the proxy says that the message went nowhere. No answer, or one
// with no code known to mean that, leaves it open.
function neverLeft(error) {
  return error.name === "AuthError" || error.name === "LoginExpired" || NOT_SENT_CODES.has(error.code);
}

const edits = (mode) => mode !== undefined && mode.initialText !== undefined;

// `send(chatId, payload)` sends `{ text, id }` and what the `payload` hooks add. `onUnsure` is told
// of a chat that may or may not have got a message. A channel names its button (`sendLabel`), and
// has Enter start a new line (`enterSends: false`).
export function createComposer({
  send,
  onUnsure = () => {},
  placeholder = "Type a message",
  sendLabel = "",
  enterSends = true,
}) {
  let sendingTo = null;
  let chatId = null;
  let key = null;

  const input = el("textarea", "composer-input");
  input.rows = 1;
  input.placeholder = placeholder;
  input.setAttribute("aria-label", placeholder);
  input.maxLength = MAX_CHARS;
  const button = el("button", "composer-send", sendLabel || icon("send", 20));
  button.type = "button";
  button.classList.toggle("named", sendLabel !== "");
  button.setAttribute("aria-label", sendLabel || "Send");
  const problem = el("div", "composer-problem");
  problem.hidden = true;
  const modeLine = el("div", "composer-mode");
  modeLine.hidden = true;
  const element = el("div", "composer");

  // What the features get.
  const composer = {
    element,
    input,
    get chatId() {
      return chatId;
    },
    get key() {
      return key;
    },
    // The chat, and the draft it has here when that is not one per chat.
    setChat(id, draftKey = id) {
      if (draftKey === key) return;
      chatId = id;
      key = draftKey;
      draw();
      for (const hook of composerHooks) if (hook.chat) hook.chat(composer);
    },
    // `{ title, preview, initialText, submit(payload) }`, or `null` to end it. `submit` runs instead
    // of the send. With an `initialText` the box shows that, for an edit; without one it keeps the
    // draft, for a reply. It belongs to the chat: opening another one leaves it.
    setMode(mode) {
      if (mode) modes.set(key, { ...mode, text: mode.initialText });
      else modes.delete(key);
      problems.delete(key);
      draw();
      if (mode) input.focus();
    },
    // At the cursor, in place of what is selected.
    insert(text) {
      input.setRangeText(text, input.selectionStart, input.selectionEnd, "end");
      input.dispatchEvent(new Event("input", { bubbles: true }));
      input.focus();
    },
    // Draws the buttons again: `ready` hooks may say something else now.
    refresh: fit,
    submit,
  };

  const buttons = shown(composerButtons, composer).map((entry) => {
    const node = el("button", "composer-button", icon(entry.icon, 20));
    node.type = "button";
    node.title = entry.label;
    node.setAttribute("aria-label", entry.label);
    // The box keeps focus.
    node.addEventListener("mousedown", (event) => event.preventDefault());
    node.addEventListener("click", () => entry.run(composer, node));
    return node;
  });
  const partsAt = (place) =>
    shown(composerParts, composer)
      .filter((part) => part.place === place)
      .map((part) => part.create(composer));
  element.append(
    el(
      "div",
      "composer-box",
      modeLine,
      ...partsAt("above"),
      el("div", "composer-row", input, ...buttons, el("span", "send-divider"), button),
      ...partsAt("below"),
    ),
    problem,
  );

  function canSend() {
    const ready = input.value.trim().length > 0 || composerHooks.some((hook) => hook.ready && hook.ready(composer));
    return sendingTo === null && chatId !== null && ready;
  }

  function fit() {
    input.style.height = "auto";
    // The padding is 6 on a desktop and 10 in the phone layout (app.css).
    const max = LINE_HEIGHT * MAX_ROWS + 2 * parseFloat(getComputedStyle(input).paddingTop || "0");
    input.style.height = `${Math.min(input.scrollHeight, max)}px`;
    input.style.overflowY = input.scrollHeight > max ? "auto" : "hidden";
    button.classList.toggle("ready", canSend());
  }

  function drawMode(mode) {
    modeLine.replaceChildren();
    modeLine.hidden = !mode;
    if (!mode) return;
    const cross = el("button", "mode-close", icon("close", 16));
    cross.type = "button";
    cross.setAttribute("aria-label", "Cancel");
    cross.addEventListener("click", () => composer.setMode(null));
    const preview = mode.preview ? el("div", "mode-preview", mode.preview) : null;
    modeLine.append(el("div", "mode-text", el("div", "mode-title", mode.title), preview), cross);
  }

  // The box and the lines around it, as the open chat has them.
  function draw() {
    const mode = modes.get(key);
    const text = edits(mode) ? mode.text : drafts.get(key) || "";
    if (input.value !== text) input.value = text;
    drawMode(mode);
    fit();
    const maybe = unsure.has(key) && sendingTo !== key;
    const said = maybe ? MAYBE_SENT : problems.get(key);
    problem.replaceChildren();
    problem.hidden = !said;
    if (!said) return;
    problem.append(said);
    if (!maybe) return;
    const restore = el("button", "notice-action", "Put the text back");
    restore.type = "button";
    restore.addEventListener("click", () => {
      const lost = unsure.get(key);
      unsure.delete(key);
      putBack(key, lost);
      draw();
      input.focus();
    });
    problem.append(restore);
  }

  async function submit() {
    if (!canSend()) return;
    const [target, targetChat, text] = [key, chatId, input.value];
    const mode = modes.get(target);
    let payload = { text, id: sendId() };
    for (const hook of composerHooks) if (hook.payload) payload = { ...payload, ...hook.payload(composer, payload) };
    let outcome = "sent";
    sendingTo = target;
    problems.delete(target);
    modes.delete(target);
    if (!edits(mode)) {
      unsure.set(target, text);
      setDraft(target, "");
    }
    draw();
    try {
      await (mode ? mode.submit(payload) : send(targetChat, payload));
      if (!edits(mode)) unsure.delete(target);
    } catch (error) {
      const never = neverLeft(error);
      outcome = never ? "not sent" : "maybe sent";
      if (never || edits(mode)) problems.set(target, error.status === 503 ? SIGNED_OUT : NOT_SENT);
      // An edit that is saved twice is the same edit, so it always comes back to be tried again.
      if (edits(mode)) {
        if (!modes.has(target)) modes.set(target, { ...mode, text });
      } else if (never) {
        unsure.delete(target);
        if (mode && !modes.has(target)) modes.set(target, mode);
        putBack(target, text);
      } else {
        onUnsure(targetChat);
      }
    } finally {
      sendingTo = null;
      keep();
      draw();
    }
    for (const hook of composerHooks) if (hook.done) hook.done(composer, { outcome, payload, chatId: targetChat, key: target });
  }

  input.addEventListener("input", (event) => {
    const mode = modes.get(key);
    if (edits(mode)) mode.text = input.value;
    else if (key !== null) setDraft(key, input.value);
    fit();
    for (const hook of composerHooks) if (hook.input) hook.input(composer, event);
  });
  input.addEventListener("keydown", (event) => {
    if (composerHooks.some((hook) => hook.keydown && hook.keydown(composer, event))) return;
    if (event.key === "Escape" && modes.has(key)) composer.setMode(null);
    if (event.key === "Enter" && enterSends && !event.shiftKey && !event.isComposing && !TOUCH.matches) {
      event.preventDefault();
      submit();
    }
  });
  // The box keeps focus, so a phone keyboard stays open after a send.
  button.addEventListener("mousedown", (event) => event.preventDefault());
  button.addEventListener("click", () => submit());

  return composer;
}
