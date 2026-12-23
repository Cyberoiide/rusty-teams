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

// Draft key to `{ text, list }`: the draft's text as last seen, and the mentions picked in it,
// `{ kind, id, text, start }` with `start` the offset of their `@`.
const picked = new Map();
// The same of a send under way, by send id, and of one with no clear answer, by draft key: both
// come back with their text.
const sending = new Map();
const unsure = new Map();
const lists = new WeakMap();

const pickedIn = (key) => picked.get(key)?.list || [];
const WORD = /[\p{L}\p{N}]/u;
// What may stand before an `@` that opens a mention (core/src/mentions.rs `opens_mention`).
const OPENS = /[\s([{"'<,:;]/;
// Code and links, where the server names nobody.
const UNNAMED = /```[\s\S]*?(?:```|$)|`[^`\n]+`|\[[^\]\n]*\]\([^)\n]*\)/g;

const endOf = (pick) => pick.start + pick.text.length + 1;

// The pick still reads `@name` at its place, as a whole word.
const stands = (text, pick) => text.startsWith(`@${pick.text}`, pick.start) && !WORD.test(String.fromCodePoint(text.codePointAt(endOf(pick)) ?? 32));

function offsets(text, name) {
  const found = [];
  for (let at = text.indexOf(name); at >= 0; at = text.indexOf(name, at + 1)) found.push(at);
  return found;
}

// `list` of `old` moved to `text`: a pick before the change stays and one after it moves. One the
// change touches, as Bold does around it, is found again by its count, or is gone. A change ends at
// the caret, so what follows it is the same: deleting the first of "@Sam @Sam" keeps the second.
function follow(list, old, text, caret) {
  let suffix = 0;
  while (suffix < text.length - caret && suffix < old.length && old.at(-1 - suffix) === text.at(-1 - suffix)) suffix += 1;
  let prefix = 0;
  while (prefix < old.length - suffix && prefix < text.length - suffix && old[prefix] === text[prefix]) prefix += 1;
  const place = (pick) => {
    if (endOf(pick) <= prefix) return pick.start;
    if (pick.start >= old.length - suffix) return pick.start + text.length - old.length;
    const [before, after] = [offsets(old, `@${pick.text}`), offsets(text, `@${pick.text}`)];
    return before.length === after.length ? after[before.indexOf(pick.start)] : -1;
  };
  return list.map((pick) => ({ ...pick, start: place(pick) })).filter((pick) => pick.start >= 0 && stands(text, pick));
}

// The picks to send, in the order of the text. The server gives each one the first `@name` it can
// use after the one before (core/src/mentions.rs), so a pick it would pass over must not go: it
// would take the place of a later one of that name.
export function mentionsIn(composer) {
  const text = composer.input.value;
  const unnamed = [...text.matchAll(UNNAMED)].map((match) => [match.index, match.index + match[0].length]);
  return pickedIn(composer.key)
    .filter((pick) => {
      // The marks of bold, italic and strikethrough are gone when the server looks.
      const before = text.slice(0, pick.start).replace(/[*_~]+$/, "").at(-1);
      const opens = before === undefined || OPENS.test(before);
      return opens && stands(text, pick) && !unnamed.some(([start, end]) => start <= pick.start && pick.start < end);
    })
    .sort((a, b) => a.start - b.start);
}

// The text of a send is back in the draft, before what was typed since (composer.js `putBack`).
function comeBack(key, sent) {
  const typed = picked.get(key) || { text: "", list: [] };
  const moved = typed.list.map((pick) => ({ ...pick, start: pick.start + sent.text.length + 1 }));
  picked.set(key, { text: typed.text ? `${sent.text}\n${typed.text}` : sent.text, list: [...sent.list, ...moved] });
}

// The `@query` before the caret, as `{ start, end, query }`, or null. A picked mention, which
// begins at one of `starts`, is no query.
function activeMention(text, cursor, starts = []) {
  const before = text.slice(0, cursor);
  const at = before.lastIndexOf("@");
  if (at < 0 || (at > 0 && !/\s/.test(before[at - 1]))) return null;
  const query = before.slice(at + 1);
  const rejected =
    query.includes("\n") ||
    /^\s|\s$/.test(query) ||
    [...query].length > MAX_QUERY_CHARS ||
    query.split(/\s+/).filter(Boolean).length > MAX_QUERY_WORDS ||
    starts.includes(at);
  return rejected ? null : { start: at, end: cursor, query };
}

function update(composer) {
  const list = lists.get(composer);
  if (!list) return;
  const { input } = composer;
  const found =
    inChat(composer) && !composer.mode && input.selectionStart === input.selectionEnd
      ? activeMention(input.value, input.selectionStart, pickedIn(composer.key).map((pick) => pick.start))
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
  // The input event of the edit moves the other picks.
  edit(composer, found.start, found.end, `@${person.name} `);
  pickedIn(composer.key).push({ kind: person.kind, id: person.id, text: person.name, start: found.start });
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
    // An edit of another message shows its own text: the draft and its picks wait.
    if (composer.key !== null && composer.mode?.initialText === undefined) {
      const state = picked.get(composer.key) || { text: "", list: [] };
      const text = composer.input.value;
      picked.set(composer.key, { text, list: follow(state.list, state.text, text, composer.input.selectionEnd) });
    }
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
  payload(composer, { id }) {
    if (!inChat(composer) || composer.mode?.initialText !== undefined) return {};
    const mentions = mentionsIn(composer).slice(0, MAX_MENTIONS);
    // The box empties: what is typed meanwhile is a new draft.
    sending.set(id, { text: composer.input.value, list: pickedIn(composer.key) });
    picked.delete(composer.key);
    // The route of a reply takes no mentions.
    if (composer.mode || mentions.length === 0) return {};
    return { mentions: mentions.map(({ kind, id: target, text }) => ({ kind, id: target, text })) };
  },
  done(composer, { outcome, payload, key }) {
    const sent = sending.get(payload.id);
    if (!sent) return;
    sending.delete(payload.id);
    unsure.delete(key);
    if (outcome === "not sent") comeBack(key, sent);
    if (outcome === "maybe sent") unsure.set(key, sent);
  },
  restored(composer, { key, text }) {
    const sent = unsure.get(key);
    unsure.delete(key);
    comeBack(key, sent && sent.text === text ? sent : { text, list: [] });
  },
});
