// Keyboard shortcuts of the actions this page has (views/shortcuts.rs), and their list. None fires
// while typing in a box; app.js already keeps them all from an open dialog.
import { chatHref, el } from "../../dom.js";
import { app, guard, shortcuts } from "../../registry.js";
import { dialog } from "../../ui.js";

const MAC = /Mac|iPhone|iPad/.test(navigator.platform);
const KEY_NAMES = { mod: MAC ? "⌘" : "Ctrl", alt: MAC ? "⌥" : "Alt", shift: "Shift", arrowup: "Up", arrowdown: "Down" };

const typing = () => Boolean(document.activeElement?.closest?.("input, textarea, select, [contenteditable]"));

// "mod+alt+arrowup" as the keys read: ["Ctrl", "Alt", "Up"].
export const keyNames = (keys) =>
  keys.split(/\+(?!$)/).map((part) => KEY_NAMES[part] ?? (part.length === 1 ? part.toUpperCase() : part));

// The chat `step` places away from the open one in the list, the first unread one that way when
// `unread`; none past either end.
export function chatAfter(chats, currentId, step, unread = false) {
  const at = chats.findIndex(({ id }) => id === currentId);
  let index = at === -1 ? (step > 0 ? -1 : chats.length) : at;
  for (index += step; index >= 0 && index < chats.length; index += step) {
    if (!unread || chats[index].unread) return chats[index];
  }
  return null;
}

function goToChat(step, unread) {
  const found = chatAfter(app.chats(), app.conversation.current(), step, unread);
  if (found) location.hash = chatHref(found.id);
}

export function openShortcuts() {
  const rows = [...shortcuts]
    .sort((a, b) => (a.order ?? 100) - (b.order ?? 100))
    .map(({ keys, label }) =>
      el(
        "div",
        "settings-more-shortcut",
        el("span", "settings-more-shortcut-label", label),
        el("span", "settings-more-keys", ...keyNames(keys).map((name) => el("kbd", "settings-more-key", name))),
      ),
    );
  dialog({ title: "Keyboard shortcuts", body: el("div", "settings-more-shortcuts", ...rows) });
}

const own = [
  { id: "shortcuts", order: 10, keys: "mod+.", label: "Keyboard shortcuts", run: openShortcuts },
  { id: "settings", order: 11, keys: "mod+,", label: "Settings", run: () => void (location.hash = "#/settings") },
  { id: "previous-chat", order: 30, keys: "alt+arrowup", label: "Previous chat", run: () => goToChat(-1, false) },
  { id: "next-chat", order: 31, keys: "alt+arrowdown", label: "Next chat", run: () => goToChat(1, false) },
  {
    id: "previous-unread",
    order: 32,
    keys: "mod+alt+arrowup",
    label: "Go to previous unread conversation",
    run: () => goToChat(-1, true),
  },
  { id: "next-unread", order: 33, keys: "mod+alt+arrowdown", label: "Go to next unread conversation", run: () => goToChat(1, true) },
];

for (const shortcut of own) {
  // Not found while typing, so the key stays the box's; the list shows them all regardless.
  shortcuts.push({ ...shortcut, visible: () => !typing(), run: () => guard(shortcut.run) });
}
