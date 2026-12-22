// The message box (crates/app/src/views/composer.rs): "Type a message", the send button.
// Enter sends, Shift+Enter starts a new line; on a touch screen, which has no Shift+Enter, Return
// starts a new line and the send button sends. Drafts stay per chat while the page is open.
import { el, icon } from "./dom.js";

const MAX_CHARS = 28000;
const LINE_HEIGHT = 20;
const MAX_ROWS = 8;
const TOUCH = window.matchMedia("(pointer: coarse)");

export function createComposer({ send }) {
  const drafts = new Map();
  let chatId = null;
  let sending = false;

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
    return !sending && chatId !== null && input.value.trim().length > 0;
  }

  function fit() {
    input.style.height = "auto";
    // The padding is 6 on a desktop and 10 in the phone layout (app.css).
    const max = LINE_HEIGHT * MAX_ROWS + 2 * parseFloat(getComputedStyle(input).paddingTop || "0");
    input.style.height = `${Math.min(input.scrollHeight, max)}px`;
    input.style.overflowY = input.scrollHeight > max ? "auto" : "hidden";
    button.classList.toggle("ready", canSend());
  }

  function say(text) {
    problem.textContent = text || "";
    problem.hidden = !text;
  }

  async function submit() {
    if (!canSend()) return;
    const target = chatId;
    const text = input.value;
    sending = true;
    fit();
    try {
      await send(target, text);
      drafts.delete(target);
      if (chatId === target) {
        input.value = "";
        say(null);
      }
    } catch (error) {
      // Signed out: the page shows the token form, the text stays in the draft.
      if (error && error.name === "AuthError") return;
      say(error && error.status === 503 ? "Not sent: Teams is not signed in." : "Not sent. Try again.");
    } finally {
      sending = false;
      fit();
    }
  }

  input.addEventListener("input", () => {
    if (chatId !== null) drafts.set(chatId, input.value);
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
      input.value = (id !== null && drafts.get(id)) || "";
      say(null);
      fit();
    },
  };
}
