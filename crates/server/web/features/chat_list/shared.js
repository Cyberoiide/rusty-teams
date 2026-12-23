// What the parts of the chat list share: the sections on the screen, and writes that say when
// they fail.
import { api } from "../../api.js";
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

// Runs a write that reaches others, from the button of a dialog. When Teams may have it although no
// good answer came, the dialog closes and `unsure` is said: pressing again would do it twice.
export async function reachOthers(work, unsure) {
  try {
    await work();
  } catch (error) {
    const never = error.name === "AuthError" || error.name === "LoginExpired" || (error.code && error.status !== 504);
    if (never) throw error;
    app.failed(error);
    toast(unsure);
    app.refreshList();
  }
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
