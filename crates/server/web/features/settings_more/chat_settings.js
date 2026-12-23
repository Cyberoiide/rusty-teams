// The chat settings the Teams account keeps, as Settings and the chat box both use them, and the
// account's "When writing a message, press Enter to" in the chat box.
//
// Safety first: until a fresh answer from Teams says "Send the message", plain Enter makes a new
// line, so a half-written draft never goes out on a guess. Send and Ctrl+Enter always send. A
// stale answer (Teams not reached) never replaces a fresh one, and an answer to a read that
// started before a save is dropped: the save's answer is newer. Touch screens and channel boxes
// keep their own way.
import { api } from "../../api.js";
import { composerHooks, live } from "../../registry.js";

const PATH = "/api/settings/chats";
const TOUCH = matchMedia("(pointer: coarse)");
const RETRY_MIN_MS = 2000;
const RETRY_MAX_MS = 60000;

let shown = null;
let fresh = false;
// Bumped by a save and by a sign-out: a read that started before is not taken.
let epoch = 0;
let reading = null;
let retryAt = 0;
let retry = RETRY_MIN_MS;

// The settings to show, `null` before the first answer; `stale` when Teams was not reached.
export const current = () => shown;

function wait() {
  retryAt = Date.now() + retry;
  retry = Math.min(retry * 2, RETRY_MAX_MS);
}

// One read at a time; it settles once its answer is applied.
export function read() {
  if (reading) return reading;
  const before = epoch;
  const request = api("GET", PATH)
    .then((answer) => {
      if (epoch !== before) return;
      if (!answer.stale) [shown, fresh] = [answer, true];
      else if (!fresh) shown = answer;
    })
    .finally(() => {
      if (reading === request) reading = null;
    });
  reading = request;
  return request;
}

export async function save(body) {
  const before = epoch;
  const answer = await api("PUT", PATH, body);
  if (epoch !== before) return answer;
  epoch += 1;
  [shown, fresh] = [answer, true];
  return answer;
}

// Teams signed out: the next sign-in may be another account, so nothing read before is its, nor
// the answer of a read under way. Plain Enter makes a line again until a fresh read.
live.push({
  id: "enter-key",
  type: "status",
  handle({ data }) {
    if (data?.teams_signed_in !== false) return;
    epoch += 1;
    reading = null;
    [shown, fresh, retryAt, retry] = [null, false, 0, RETRY_MIN_MS];
  },
});

// For the chat box: read early, before anything is typed; after a stale or failed answer, again
// only after a pause that doubles each time.
function preload() {
  if (fresh || reading || Date.now() < retryAt) return;
  const before = epoch;
  const settled = () => {
    if (before !== epoch) return;
    if (fresh) retry = RETRY_MIN_MS;
    else wait();
  };
  read().then(settled, settled);
}

const ours = (composer) => composer.kind === "chat" && !TOUCH.matches;
const focused = new WeakSet();

composerHooks.push({
  id: "enter-key",
  chat(composer) {
    if (!ours(composer)) return;
    if (!focused.has(composer)) {
      focused.add(composer);
      composer.input.addEventListener("focus", () => ours(composer) && preload());
    }
    preload();
  },
  keydown(composer, event) {
    if (!ours(composer)) return false;
    preload();
    if (event.key !== "Enter") return false;
    // An IME choosing a word: the key is its, never a send.
    if (event.isComposing || event.keyCode === 229) return true;
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return false;
    return !(fresh && shown.enter_key === "send");
  },
});
