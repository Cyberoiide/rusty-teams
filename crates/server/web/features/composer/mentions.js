// @mentions (desktop composer/mentions.rs): `@` at the start of a word asks the server for people
// of the chat, and picking one writes `@Name `. The send names the people whose `@Name` is still in
// the text.
import { api } from "../../api.js";
import { app, composerHooks, composerParts } from "../../registry.js";
import { chatPath, edit, inChat } from "./shared.js";
import { createSuggest } from "./suggest.js";

const DEBOUNCE_MS = 150;
// As the desktop: a longer query is not a name.
const MAX_QUERY_CHARS = 32;
const MAX_QUERY_WORDS = 3;
// The server takes at most this many (composer contract).
const MAX_MENTIONS = 20;
const KIND_LABELS = { channel: "Channel", tag: "Tag", team: "Team" };

// Draft key to the mentions picked there: `{ kind, id, text }`.
const picked = new Map();
const lists = new WeakMap();

const pickedIn = (key) => picked.get(key) || [];

// The picked mentions whose `@text` is still in the box.
export function mentionsIn(composer) {
  const text = composer.input.value;
  const seen = new Set();
  const kept = pickedIn(composer.key).filter((mention) => {
    const known = `${mention.kind} ${mention.id} ${mention.text}`;
    if (seen.has(known) || !text.includes(`@${mention.text}`)) return false;
    seen.add(known);
    return true;
  });
  // The server matches each mention after the one before it (core/src/mentions.rs): text order.
  return kept.sort((a, b) => text.indexOf(`@${a.text}`) - text.indexOf(`@${b.text}`));
}

// The `@query` before the caret, as `{ start, end, query }`, or null. A picked mention is no query.
export function activeMention(text, cursor, names = []) {
  const before = text.slice(0, cursor);
  const at = before.lastIndexOf("@");
  if (at < 0 || (at > 0 && !/\s/.test(before[at - 1]))) return null;
  const query = before.slice(at + 1);
  const rejected =
    query.includes("\n") ||
    /^\s|\s$/.test(query) ||
    [...query].length > MAX_QUERY_CHARS ||
    query.split(/\s+/).filter(Boolean).length > MAX_QUERY_WORDS ||
    names.some((name) => text.startsWith(`@${name}`, at) && cursor > at);
  return rejected ? null : { start: at, end: cursor, query };
}

function update(composer) {
  const list = lists.get(composer);
  if (!list) return;
  const { input } = composer;
  const found =
    inChat(composer) && !composer.mode && input.selectionStart === input.selectionEnd
      ? activeMention(input.value, input.selectionStart, pickedIn(composer.key).map((mention) => mention.text))
      : null;
  clearTimeout(list.timer);
  list.asked += 1;
  if (!found || list.dismissed === found.start) {
    if (!found) list.dismissed = null;
    return list.suggest.close();
  }
  const show = (people) =>
    list.suggest.show({
      items: (people || []).map((person) => ({
        key: `${person.kind} ${person.id}`,
        label: person.name,
        detail: person.detail || KIND_LABELS[person.kind] || "",
        person,
      })),
      empty: people === null ? "Loading ..." : "No results",
      onPick: ({ person }) => choose(composer, found, person),
    });
  if (!list.suggest.open) show(null);
  const mine = list.asked;
  const chat = composer.chatId;
  list.timer = setTimeout(async () => {
    try {
      const people = await api("GET", chatPath(composer, `/mentions?q=${encodeURIComponent(found.query)}`));
      // A later keystroke asked again, or the chat changed.
      if (mine === list.asked && chat === composer.chatId) show(people);
    } catch (error) {
      app.failed(error);
      if (mine === list.asked) list.suggest.close();
    }
  }, DEBOUNCE_MS);
}

function choose(composer, found, person) {
  const mentions = picked.get(composer.key) || [];
  mentions.push({ kind: person.kind, id: person.id, text: person.name });
  picked.set(composer.key, mentions);
  edit(composer, found.start, found.end, `@${person.name} `);
}

composerParts.push({
  id: "mentions",
  place: "above",
  visible: inChat,
  create(composer) {
    const suggest = createSuggest("composer-mentions", "People");
    lists.set(composer, { suggest, timer: null, asked: 0, dismissed: null });
    return suggest.node;
  },
});

composerHooks.push({
  id: "mentions",
  chat(composer) {
    const list = lists.get(composer);
    if (list) {
      list.asked += 1;
      list.suggest.close();
    }
  },
  input(composer) {
    // A pick whose `@text` was deleted is gone: picking the same name again names the new one.
    if (picked.has(composer.key)) picked.set(composer.key, mentionsIn(composer));
    update(composer);
  },
  keydown(composer, event) {
    const list = lists.get(composer);
    if (!list || !list.suggest.open) return false;
    if (event.key === "Escape") {
      const found = activeMention(composer.input.value, composer.input.selectionStart);
      list.dismissed = found ? found.start : null;
    }
    return list.suggest.keydown(event);
  },
  payload(composer) {
    if (!inChat(composer) || composer.mode) return {};
    const mentions = mentionsIn(composer).slice(0, MAX_MENTIONS);
    return mentions.length > 0 ? { mentions } : {};
  },
  done(composer, { outcome, payload, key }) {
    if (outcome === "not sent" || !payload.mentions) return;
    const gone = new Set(payload.mentions);
    picked.set(key, pickedIn(key).filter((mention) => !gone.has(mention)));
  },
});
