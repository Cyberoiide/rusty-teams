// The message box (crates/app/src/views/composer.rs): "Type a message", the send button.
// Enter sends, Shift+Enter starts a new line; on a touch screen, which has no Shift+Enter, Return
// starts a new line and the send button sends. Drafts stay per chat until the tab is closed, also
// when the page is loaded again.
import { el, icon } from "./dom.js";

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

// Shared by every composer of this page: signing in again makes a new one. `unsure` is, per chat,
// the text of a send without a clear answer. It is filled when a send starts, so a page the phone
// throws away meanwhile still knows about it. The next send in that chat replaces it.
const { drafts, unsure } = loadKept();
// Per chat, why its last message was not sent.
const problems = new Map();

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

// `onUnsure` is told of a chat that may or may not have got a message.
export function createComposer({ send, onUnsure }) {
  let sendingTo = null;
  let chatId = null;

  const input = el("textarea", "composer-input");
  input.rows = 1;
  input.placeholder = "Type a message";
  input.setAttribute("aria-label", "Type a message");
  input.maxLength = MAX_CHARS;
  const button = el("button", "composer-send", icon("send", 20));
  button.type = "button";
  button.setAttribute("aria-label", "Send");
  const problem = el("div", "composer-problem");
  problem.hidden = true;
  const element = el(
    "div",
    "composer",
    el("div", "composer-box", el("div", "composer-row", input, el("span", "send-divider"), button)),
    problem,
  );

  function canSend() {
    return sendingTo === null && chatId !== null && input.value.trim().length > 0;
  }

  function fit() {
    input.style.height = "auto";
    // The padding is 6 on a desktop and 10 in the phone layout (app.css).
    const max = LINE_HEIGHT * MAX_ROWS + 2 * parseFloat(getComputedStyle(input).paddingTop || "0");
    input.style.height = `${Math.min(input.scrollHeight, max)}px`;
    input.style.overflowY = input.scrollHeight > max ? "auto" : "hidden";
    button.classList.toggle("ready", canSend());
  }

  // The box and the line under it, as the open chat has them.
  function draw() {
    const draft = drafts.get(chatId) || "";
    if (input.value !== draft) input.value = draft;
    fit();
    const maybe = unsure.has(chatId) && sendingTo !== chatId;
    const text = maybe ? MAYBE_SENT : problems.get(chatId);
    problem.replaceChildren();
    problem.hidden = !text;
    if (!text) return;
    problem.append(text);
    if (!maybe) return;
    const restore = el("button", "notice-action", "Put the text back");
    restore.type = "button";
    restore.addEventListener("click", () => {
      const lost = unsure.get(chatId);
      unsure.delete(chatId);
      putBack(chatId, lost);
      draw();
      input.focus();
    });
    problem.append(restore);
  }

  async function submit() {
    if (!canSend()) return;
    const target = chatId;
    const text = input.value;
    sendingTo = target;
    problems.delete(target);
    unsure.set(target, text);
    setDraft(target, "");
    draw();
    try {
      await send(target, text);
      unsure.delete(target);
    } catch (error) {
      if (neverLeft(error)) {
        unsure.delete(target);
        problems.set(target, error.status === 503 ? SIGNED_OUT : NOT_SENT);
        putBack(target, text);
      } else {
        onUnsure(target);
      }
    } finally {
      sendingTo = null;
      keep();
      draw();
    }
  }

  input.addEventListener("input", () => {
    if (chatId !== null) setDraft(chatId, input.value);
    fit();
  });
  input.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing && !TOUCH.matches) {
      event.preventDefault();
      submit();
    }
  });
  // The box keeps focus, so a phone keyboard stays open after a send.
  button.addEventListener("mousedown", (event) => event.preventDefault());
  button.addEventListener("click", () => submit());

  return {
    element,
    setChat(id) {
      if (id === chatId) return;
      chatId = id;
      draw();
    },
  };
}
