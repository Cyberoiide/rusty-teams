// Slash commands (desktop composer/slash.rs): "/" as the first character lists the commands this
// page can run. Picking one removes what was typed and runs it. "/giphy cats" and Enter open the
// GIF search for "cats".
import { el } from "../../dom.js";
import { app, chatMenu, composerHooks, composerParts, guard, shortcuts, shown } from "../../registry.js";
import { dialog } from "../../ui.js";
import { openFun } from "./fun.js";
import { openSchedule } from "./schedule.js";
import { edit, inChat, replaceAll } from "./shared.js";
import { createSuggest } from "./suggest.js";

const GIPHY = /^\/giphy\s+(\S[\s\S]*)$/;
const MAC = /Mac|iPhone|iPad/.test(navigator.platform);

const chatEntry = (id, chat) => {
  const entry = chatMenu.find((item) => item.id === id);
  return entry && chat && (!entry.visible || guard(() => entry.visible(chat), false)) ? entry : null;
};

// The desktop's commands that exist on this page, by name, with when each is there.
const COMMANDS = [
  { name: "giphy", description: "Search GIFs", run: (c) => edit(c, 0, 0, "/giphy ") },
  {
    name: "leavechat",
    description: "Leave the chat",
    available: (chat) => chatEntry("leave", chat),
    run: (c, chat) => chatEntry("leave", chat).run(chat, c.input),
  },
  {
    name: "mute",
    description: "Mute the chat",
    available: (chat) => chatEntry("mute", chat) && !chat.muted,
    run: (c, chat) => chatEntry("mute", chat).run(chat, c.input),
  },
  { name: "schedulemessage", description: "Schedule a message", run: (c) => openSchedule(c) },
  { name: "settings", description: "Open Settings", run: () => void (location.hash = "#/settings") },
  { name: "shortcuts", description: "Open keyboard shortcuts", run: () => showShortcuts() },
  {
    name: "unmute",
    description: "Unmute the chat",
    available: (chat) => chatEntry("mute", chat) && chat.muted,
    run: (c, chat) => chatEntry("mute", chat).run(chat, c.input),
  },
];

// The command typed so far: the text starts with "/" and the caret is at the end of its first word.
export function activeCommand(text, cursor) {
  if (!text.startsWith("/") || cursor === 0) return null;
  const typed = text.slice(1, cursor);
  if (/\s/.test(typed)) return null;
  const space = text.search(/\s/);
  if (cursor < (space < 0 ? text.length : space)) return null;
  return typed.toLowerCase();
}

// Names that start with the query, then names that hold it, then descriptions that do.
export function matching(query, chat) {
  const there = COMMANDS.filter((command) => !command.available || command.available(chat));
  const starts = there.filter((command) => command.name.startsWith(query));
  const holds = there.filter((command) => !command.name.startsWith(query) && command.name.includes(query));
  const described = there.filter(
    (command) => !command.name.includes(query) && command.description.toLowerCase().includes(query),
  );
  return [...starts, ...holds, ...described];
}

const keyNames = (keys) =>
  keys
    .split("+")
    .map((part) => ({ mod: MAC ? "Cmd" : "Ctrl", alt: MAC ? "Option" : "Alt", shift: "Shift" })[part] || part.toUpperCase())
    .join("+");

function showShortcuts() {
  const list = shown(shortcuts);
  const body =
    list.length > 0
      ? el(
          "div",
          "composer-shortcuts",
          ...list.map((entry) =>
            el("div", "composer-shortcut", el("span", "composer-shortcut-label", entry.label), el("kbd", "composer-shortcut-keys", keyNames(entry.keys))),
          ),
        )
      : el("p", "dialog-text", "No matching shortcuts");
  dialog({ title: "Keyboard shortcuts", body });
}

const lists = new WeakMap();

function update(composer) {
  const suggest = lists.get(composer);
  if (!suggest) return;
  const { input } = composer;
  const query =
    inChat(composer) && !composer.mode && input.selectionStart === input.selectionEnd
      ? activeCommand(input.value, input.selectionStart)
      : null;
  if (query === null) return suggest.close();
  const chat = app.chat ? app.chat(composer.chatId) : null;
  const end = input.selectionStart;
  suggest.show({
    header: "Commands",
    empty: "No results",
    items: matching(query, chat).map((command) => ({
      key: command.name,
      label: `/${command.name}`,
      detail: command.description,
      command,
    })),
    onPick({ command }) {
      edit(composer, 0, end, "");
      command.run(composer, chat);
    },
  });
}

composerParts.push({
  id: "slash",
  place: "above",
  visible: inChat,
  create(composer) {
    const suggest = createSuggest("composer-slash", "Commands");
    lists.set(composer, suggest);
    return suggest.node;
  },
});

composerHooks.push({
  id: "slash",
  chat: (composer) => lists.get(composer)?.close(),
  input: (composer) => update(composer),
  keydown(composer, event) {
    const suggest = lists.get(composer);
    if (!suggest) return false;
    if (suggest.open) return suggest.keydown(event);
    const words = GIPHY.exec(composer.input.value);
    if (event.key !== "Enter" || event.shiftKey || event.isComposing || !words || composer.mode) return false;
    event.preventDefault();
    replaceAll(composer, "");
    openFun(composer, composer.input, { tab: "gif", query: words[1].trim() });
    return true;
  },
});
