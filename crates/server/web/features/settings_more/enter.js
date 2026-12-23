// The account's "When writing a message, press Enter to": with "Start a new line", plain Enter makes
// a new line in the chat box and Ctrl+Enter sends. Until the account was read, and while it cannot
// be, the box keeps its own way. A touch screen already makes Return a new line.
import { api } from "../../api.js";
import { composerHooks } from "../../registry.js";

const TOUCH = matchMedia("(pointer: coarse)");
const RETRY_MS = 30000;

let enterKey = null;
let reading = false;
let failedAt = -Infinity;

// Settings tell what the account has after each read or change.
export const setEnterKey = (value) => void (enterKey = value);

function read() {
  if (reading || enterKey !== null || Date.now() - failedAt < RETRY_MS) return;
  reading = true;
  api("GET", "/api/settings/chats")
    .then((answer) => setEnterKey(answer.enter_key), () => void (failedAt = Date.now()))
    .finally(() => void (reading = false));
}

composerHooks.push({
  id: "enter-key",
  keydown(composer, event) {
    if (composer.kind !== "chat") return false;
    read();
    const plain = !event.ctrlKey && !event.metaKey && !event.shiftKey && !event.altKey;
    return event.key === "Enter" && plain && !event.isComposing && enterKey === "new_line" && !TOUCH.matches;
  },
});
