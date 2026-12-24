// The message box (crates/app/src/views/composer.rs): "Type a message", the send button.
// Enter sends, Shift+Enter starts a new line; on a touch screen, which has no Shift+Enter, Return
// starts a new line and the send button sends. Drafts stay per chat on this device, also when iOS
// closes the home screen app. Features add buttons, parts and hooks (registry.js), and put the
// box in a mode, such as a reply or an edit.
import { sendId } from "./api.js";
import { el, icon } from "./dom.js";
import { composerButtons, composerHooks, composerParts, guard, shown } from "./registry.js";

const MAX_CHARS = 28000;
const LINE_HEIGHT = 20;
const MAX_ROWS = 8;
const TOUCH = window.matchMedia("(pointer: coarse)");
const KEPT_KEY = "rt.drafts";
const NOT_SENT = "Not sent. Try again.";
// What to change, for a send that would fail again as it is, by the server's error code.
export const SAID = {
  mentions: "Not sent: a mention could not be placed. Remove the formatting around it, or its @.",
  "custom emoji": "Custom emoji cannot go in a scheduled message.",
};
const SIGNED_OUT = "Not sent: Teams is not signed in.";
const MAYBE_SENT = "This may have been sent. Check the chat before sending again. ";
// The server's error codes that say the message went nowhere (web/api.rs, send_message, and the
// composer feature's checks of uploads, objects, mentions and times).
const NOT_SENT_CODES = new Set([
  "not sent",
  "teams not signed in",
  "text",
  "id",
  "uploads",
  "objects",
  "mentions",
  "custom emoji",
  "at",
  "too big",
  "picture",
  "name",
]);

function loadKept() {
  try {
    const kept = JSON.parse(localStorage.getItem(KEPT_KEY) || "{}");
    return { drafts: new Map(kept.drafts), unsure: new Map(kept.unsure), picks: new Map(kept.picks), unsurePicks: new Map(kept.unsurePicks) };
  } catch {
    return { drafts: new Map(), unsure: new Map(), picks: new Map(), unsurePicks: new Map() };
  }
}

// Shared by every composer of this page: signing in again makes a new one. All are per draft key,
// which is the chat, or the channel and thread. `unsure` is the text of a send without a clear
// answer. It is filled when a send starts, so a page the phone throws away meanwhile still knows
// about it. The next send there replaces it. `picks` and `unsurePicks` are the mentions of each
// (features/composer/mentions.js).
export const { drafts, unsure, picks, unsurePicks } = loadKept();
// Why the last message was not sent.
const problems = new Map();
// What the box does instead of sending: see `setMode`. An edit keeps its `text` here, the draft of
// the chat waits.
const modes = new Map();
// Chats Teams keeps under another id than the one they were opened with: old id to new id.
const aliases = new Map();
const current = (id) => {
  for (let hops = 0; aliases.has(id) && hops < 8; hops++) id = aliases.get(id);
  return id;
};

// A new 1:1 chat that Teams made under another id (CoreEvent::ChatRekeyed): its draft, the text
// of an unclear send, the mentions, the mode and the last problem go along. Two drafts are joined
// as `putBack` does, the moved one first. The moved unclear send and problem are the newer ones,
// so they win; the new id keeps its own mode. A send still under way finds its chat through
// `current`.
export function rekey(from, to) {
  if (from === to) return;
  aliases.delete(to);
  aliases.set(from, to);
  const moved = drafts.get(from);
  const typed = drafts.get(to);
  if (moved && typed) {
    const joined = `${moved}\n${typed}`;
    const shift = moved.length + 1;
    const list = [...(picks.get(from)?.list || []), ...(picks.get(to)?.list || []).map((pick) => ({ ...pick, start: pick.start + shift }))];
    drafts.set(to, joined);
    if (list.length > 0) picks.set(to, { text: joined, list });
    drafts.delete(from);
    picks.delete(from);
  }
  for (const [map, newer] of [[drafts, false], [picks, false], [unsure, true], [unsurePicks, true], [modes, false], [problems, true]]) {
    if (!map.has(from)) continue;
    if (newer || !map.has(to)) map.set(to, map.get(from));
    map.delete(from);
  }
  keep();
}

export function keep() {
  try {
    localStorage.setItem(KEPT_KEY, JSON.stringify({ drafts: [...drafts], unsure: [...unsure], picks: [...picks], unsurePicks: [...unsurePicks] }));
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
export function neverLeft(error) {
  return error.name === "AuthError" || error.name === "LoginExpired" || NOT_SENT_CODES.has(error.code);
}

// A symbol named `*_color` keeps its colours: drawn as a mask, it would be one blot.
function glyph(name) {
  if (!String(name).endsWith("_color")) return icon(name, 20);
  const picture = el("img", "composer-glyph");
  picture.src = `/symbols/${name}.svg`;
  picture.alt = "";
  picture.width = 20;
  picture.height = 20;
  return picture;
}

const edits = (mode) => mode !== undefined && mode.initialText !== undefined;

// One feature's hook that throws must not break the box: it counts as `fallback`.
const ask = (name, fallback, ...args) =>
  composerHooks.map((hook) => (hook[name] ? guard(() => hook[name](...args), fallback) : fallback));

// `send(chatId, payload)` sends `{ text, id }` and what the `payload` hooks add. `onUnsure` is told
// of a chat that may or may not have got a message. A channel names its button (`sendLabel`), and
// has Enter start a new line (`enterSends: false`). `kind` tells features which box this is: "chat",
// or what a channel passes.
export function createComposer({
  send,
  onUnsure = () => {},
  placeholder = "Type a message",
  sendLabel = "",
  enterSends = true,
  kind = "chat",
}) {
  let sendingTo = null;
  let chatId = null;
  let key = null;

  const input = el("textarea", "composer-input");
  input.rows = 1;
  input.placeholder = placeholder;
  input.setAttribute("aria-label", placeholder);
  input.maxLength = MAX_CHARS;
  // The browser's and the phone's own spelling check and corrections.
  input.spellcheck = true;
  input.setAttribute("autocapitalize", "sentences");
  input.setAttribute("autocorrect", "on");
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
    sendButton: button,
    kind,
    get chatId() {
      return chatId;
    },
    get key() {
      return key;
    },
    // What `setMode` gave for the open chat, or `null`.
    get mode() {
      return modes.get(key) || null;
    },
    // The chat, and the draft it has here when that is not one per chat.
    setChat(id, draftKey = id) {
      if (draftKey === key) return;
      chatId = id;
      key = draftKey;
      draw();
      ask("chat", null, composer);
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
    const node = el("button", "composer-button", glyph(entry.icon));
    node.type = "button";
    node.title = entry.label;
    node.setAttribute("aria-label", entry.label);
    node.dataset.button = entry.id;
    // The box keeps focus.
    node.addEventListener("mousedown", (event) => event.preventDefault());
    node.addEventListener("click", () => guard(() => entry.run(composer, node)));
    return node;
  });
  const partsAt = (place) =>
    shown(composerParts, composer)
      .filter((part) => part.place === place)
      .map((part) => guard(() => part.create(composer)))
      .filter(Boolean);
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
    const ready = input.value.trim().length > 0 || ask("ready", false, composer).some(Boolean);
    // A `busy` hook holds the send back, such as for an attachment still uploading.
    return sendingTo === null && chatId !== null && ready && !ask("busy", false, composer).some(Boolean);
  }

  function fit() {
    button.classList.toggle("ready", canSend());
    // Empty, it is one line, as app.css sizes it: measuring would lay the whole page out at each
    // chat that opens, before its messages are there, and once more after.
    if (input.value === "") {
      input.style.height = "";
      input.style.overflowY = "";
      return;
    }
    input.style.height = "auto";
    // The padding is 6 on a desktop and 10 in the phone layout (app.css).
    const max = LINE_HEIGHT * MAX_ROWS + 2 * parseFloat(getComputedStyle(input).paddingTop || "0");
    input.style.height = `${Math.min(input.scrollHeight, max)}px`;
    input.style.overflowY = input.scrollHeight > max ? "auto" : "hidden";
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
    ask("drawn", null, composer);
    const maybe = unsure.has(key) && current(sendingTo) !== key;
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
      ask("restored", null, composer, { key, text: lost });
      input.focus();
    });
    problem.append(restore);
  }

  async function submit() {
    if (!canSend()) return;
    const [target, targetChat, text] = [key, chatId, input.value];
    const mode = modes.get(target);
    let payload = { text, id: sendId() };
    for (const hook of composerHooks) {
      if (hook.payload) payload = { ...payload, ...guard(() => hook.payload(composer, payload), {}) };
    }
    let outcome = "sent";
    let code = null;
    sendingTo = target;
    problems.delete(target);
    modes.delete(target);
    if (!edits(mode)) {
      unsure.set(target, text);
      setDraft(target, "");
    }
    draw();
    // The chat may have moved to another id meanwhile (`rekey`).
    let now = target;
    try {
      await (mode ? mode.submit(payload) : send(targetChat, payload));
      now = current(target);
      if (!edits(mode)) unsure.delete(now);
    } catch (error) {
      now = current(target);
      const never = neverLeft(error);
      code = error.code ?? null;
      outcome = never ? "not sent" : "maybe sent";
      if (never || edits(mode)) problems.set(now, error.status === 503 ? SIGNED_OUT : SAID[code] || NOT_SENT);
      // An edit that is saved twice is the same edit, so it always comes back to be tried again.
      if (edits(mode)) {
        if (!modes.has(now)) modes.set(now, { ...mode, text });
      } else if (never) {
        unsure.delete(now);
        if (mode && !modes.has(now)) modes.set(now, mode);
        putBack(now, text);
      } else {
        onUnsure(current(targetChat));
      }
    } finally {
      sendingTo = null;
      keep();
      draw();
    }
    ask("done", null, composer, { outcome, code, payload, chatId: current(targetChat), key: now });
  }

  input.addEventListener("input", (event) => {
    const mode = modes.get(key);
    if (edits(mode)) mode.text = input.value;
    else if (key !== null) setDraft(key, input.value);
    fit();
    ask("input", null, composer, event);
  });
  input.addEventListener("keydown", (event) => {
    // Every hook sees the key, in order, until one keeps it.
    if (composerHooks.some((hook) => hook.keydown && guard(() => hook.keydown(composer, event), false))) return;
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
