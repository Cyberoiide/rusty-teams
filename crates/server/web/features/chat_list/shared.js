// What the parts of the chat list share: the sections on the screen, and writes that say when
// they fail.
import { api, sendId } from "../../api.js";
import { el } from "../../dom.js";
import { app, guard } from "../../registry.js";
import { toast } from "../../ui.js";

export const enc = encodeURIComponent;
export const chatPath = (chat) => `/api/chats/${enc(chat.id)}`;
export const isGroup = (chat) => (chat?.kind || "").toLowerCase() === "group";

// A registry callback that cannot break the area it is drawn in.
export const guarded =
  (run, fallback = null) =>
  (...args) =>
    guard(() => run(...args), fallback);

// The sections of `/api/sidebar` as last drawn (sidebar.js sets them).
let sections = [];
export function setSections(next) {
  sections = next;
}

export const sectionOf = (chatId) => sections.find((section) => section.chats.some((chat) => chat.id === chatId)) || null;

// Where a chat can be moved to: Favorites and the user's own sections.
export const folders = () => sections.filter((section) => section.kind === "favorites" || section.kind === "folder");

// A write from a menu. False when it failed, which the user is told in a toast.
export async function write(label, method, path, body) {
  try {
    await api(method, path, body);
    return true;
  } catch (error) {
    app.failed(error);
    toast(`${label} failed: ${error.code || "no answer"}`);
    return false;
  }
}

// What the server says when it did not do it. Any other failure, a proxy's own JSON too, leaves that
// open.
const NOT_DONE = new Set(["not sent", "teams not signed in"]);
const REFUSED = new Set(["people", "topic", "name", "history", "id", "not a group", "not found"]);

function notDone({ name, status, code }) {
  if (name === "AuthError" || name === "LoginExpired") return true;
  return NOT_DONE.has(code) || (status < 500 && REFUSED.has(code));
}

// The writes of these dialogs still under way, by path and body. A dialog closed while one runs and
// opened again for the same joins it: the same request never runs twice at once.
const running = new Map();

// For a dialog whose button must not do its work twice. `post` gives the answer, throws when nothing
// was done, and gives `null` when it may have worked: `note`, for the body of the dialog, then says
// `unsure`, or a toast says `later` when every dialog that waited is closed by then. Pressed again
// for the same, it sends the same id, and the server does it once.
export function postOnce(unsure, later) {
  const note = el("p", "dialog-problem");
  note.setAttribute("role", "alert");
  let id = null;
  let last = null;
  const sender = {
    note,
    busy: false,
    async post(path, body) {
      // The same group can be picked in another order. Keep the original order in the request.
      const people = body.people?.map((person) => person.id ?? person).sort();
      const key = JSON.stringify([path, people ? { ...body, people } : body]);
      let run = running.get(key);
      if (run) id = run.id;
      else {
        if (key !== last) id = sendId();
        run = { id, notes: new Set(), told: false, answer: api("POST", path, { ...body, id }) };
        running.set(key, run);
        const release = () => running.delete(key);
        run.answer.then(release, release);
      }
      last = key;
      run.notes.add(note);
      note.textContent = "";
      sender.busy = true;
      try {
        return await run.answer;
      } catch (error) {
        // The server keeps this answer to the id. After any other the id stays: a try before may have
        // worked.
        if (NOT_DONE.has(error.code)) last = null;
        if (notDone(error)) throw error;
        note.textContent = unsure;
        // Once for all the dialogs that waited on it.
        if (!run.told) {
          run.told = true;
          app.failed(error);
          app.refreshList();
          if (![...run.notes].some((shown) => shown.closest("dialog[open]"))) toast(later);
        }
        return null;
      } finally {
        sender.busy = false;
      }
    },
  };
  return sender;
}

// One line of text to type, for a name.
export function textInput(placeholder, value = "", max = 256) {
  const input = el("input", "chat-list-input");
  input.type = "text";
  input.placeholder = placeholder;
  input.setAttribute("aria-label", placeholder);
  input.maxLength = max;
  input.value = value;
  return input;
}
