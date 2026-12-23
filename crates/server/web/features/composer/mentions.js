// @mentions (desktop composer/mentions.rs): `@` at the start of a word asks the server for people
// of the chat, and picking one writes `@Name `. The send names the people whose `@Name` is still in
// the text.
import { api } from "../../api.js";
import { drafts, keep, picks, unsurePicks } from "../../composer.js";
import { el } from "../../dom.js";
import { app, composerHooks, composerParts, guard } from "../../registry.js";
import { chatPath, edit, inChat } from "./shared.js";
import { createSuggest } from "./suggest.js";

const DEBOUNCE_MS = 150;
// As the desktop: a longer query is not a name.
const MAX_QUERY_CHARS = 32;
const MAX_QUERY_WORDS = 3;
// The server takes at most this many (composer contract).
const MAX_MENTIONS = 20;
const KIND_LABELS = { channel: "Channel", tag: "Tag", team: "Team" };

// `picks`, by draft key: `{ text, list }`, the draft's text and the mentions picked in it,
// `{ kind, id, text, start }` with `start` the offset of their `@`. `unsurePicks` has those of a
// send under way or with no clear answer: they come back with its text. Both are kept with the
// drafts (composer.js).
const lists = new WeakMap();

const pickedIn = (key) => picks.get(key)?.list || [];
const WORD = /[\p{L}\p{N}]/u;
// What may stand before an `@` that opens a mention (core/src/mentions.rs `opens_mention`).
const OPENS = /[\s([{"'<,:;]/;
// The `:` that ends an emoji's `:name:` goes with it.
const EMOJI_BEFORE = /:[a-z0-9][a-z0-9_+-]{0,63}:$/;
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

const edits = (composer) => composer.mode?.initialText !== undefined;

// The picks to send, in the order of the text. The server gives each one the first `@name` it can
// use after the one before (core/src/mentions.rs), so a pick it would pass over must not go: it
// would take the place of a later one of that name. The server refuses a send with one it cannot
// place.
export function mentionsIn(composer) {
  // An edit shows another text.
  if (edits(composer)) return [];
  const text = composer.input.value;
  const unnamed = [...text.matchAll(UNNAMED)].map((match) => [match.index, match.index + match[0].length]);
  return pickedIn(composer.key)
    .filter((pick) => {
      // The marks of bold, italic and strikethrough are gone when the server looks.
      const before = text.slice(0, pick.start).replace(/[*_~]+$/, "");
      const opens = before === "" || (OPENS.test(before.at(-1)) && !EMOJI_BEFORE.test(before));
      return opens && stands(text, pick) && !unnamed.some(([start, end]) => start <= pick.start && pick.start < end);
    })
    .sort((a, b) => a.start - b.start);
}

// Says who the send will notify: a name in the box may be plain text.
function drawLine(composer) {
  const line = lists.get(composer)?.line;
  if (!line) return;
  const all = mentionsIn(composer);
  const names = all.slice(0, MAX_MENTIONS).map((pick) => pick.text).join(", ");
  line.hidden = all.length === 0;
  line.textContent = all.length > MAX_MENTIONS ? `Will notify: ${names}. Only ${MAX_MENTIONS} mentions can be notified in one message.` : `Will notify: ${names}`;
}

function put(key, text, list) {
  if (list.length > 0) picks.set(key, { text, list });
  else picks.delete(key);
  keep();
}

// The text of a send is back in the draft, before what was typed since (composer.js `putBack`).
function comeBack(key, sent) {
  const text = drafts.get(key) || "";
  const typed = picks.get(key) || { text: "", list: [] };
  const moved = typed.list.map((pick) => ({ ...pick, start: pick.start + text.length - typed.text.length }));
  put(key, text, [...sent.list, ...moved]);
}

// What an earlier page kept: only what its draft still says.
guard(() => {
  for (const [key, { list }] of [...picks]) {
    const text = drafts.get(key) || "";
    put(key, text, list.filter((pick) => stands(text, pick)));
  }
});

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
    inChat(composer) && !edits(composer) && input.selectionStart === input.selectionEnd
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
  const pick = { kind: person.kind, id: person.id, text: person.name, start: found.start };
  put(composer.key, composer.input.value, [...pickedIn(composer.key), pick]);
  drawLine(composer);
}

composerParts.push({
  id: "mentions",
  place: "above",
  visible: inChat,
  create(composer) {
    const suggest = createSuggest("composer-mentions", "People");
    const line = el("div", "composer-notify");
    line.hidden = true;
    line.setAttribute("aria-live", "polite");
    lists.set(composer, { suggest, line, timer: null, asked: 0, dismissed: null });
    const both = new DocumentFragment();
    both.append(suggest.node, line);
    return both;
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
  drawn: drawLine,
  input(composer) {
    // An edit of another message shows its own text: the draft and its picks wait.
    const state = edits(composer) ? undefined : picks.get(composer.key);
    if (state) {
      const text = composer.input.value;
      put(composer.key, text, follow(state.list, state.text, text, composer.input.selectionEnd));
    }
    drawLine(composer);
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
    if (!inChat(composer) || edits(composer)) return {};
    const mentions = mentionsIn(composer).slice(0, MAX_MENTIONS);
    // The box empties: what is typed meanwhile is a new draft.
    unsurePicks.set(composer.key, { id, text: composer.input.value, list: pickedIn(composer.key) });
    picks.delete(composer.key);
    return mentions.length > 0 ? { mentions: mentions.map(({ kind, id: target, text }) => ({ kind, id: target, text })) } : {};
  },
  done(composer, { outcome, payload, key }) {
    const sent = unsurePicks.get(key);
    if (sent?.id !== payload.id || outcome === "maybe sent") return;
    unsurePicks.delete(key);
    if (outcome === "not sent") comeBack(key, sent);
    keep();
    drawLine(composer);
  },
  restored(composer, { key, text }) {
    const sent = unsurePicks.get(key);
    unsurePicks.delete(key);
    comeBack(key, sent?.text === text ? sent : { list: [] });
    drawLine(composer);
  },
});
