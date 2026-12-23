// The `:` list of the message box (crates/app/src/views/emoji_popup.rs): the user's own emoji, then
// Unicode shortcodes. Tab or Enter puts the highlighted one in place of the `:query`.
import { el } from "../../dom.js";
import { artUrl, art, customMatches, load, target, unicode } from "./pack.js";

const PHONE = window.matchMedia("(max-width: 699px)");
const LIMIT = 10;
const MAX_QUERY = 64;
const GAP = 6;
const EDGE = 8;
// A `:` that starts the box or follows whitespace, up to the cursor.
const QUERY = /(?:^|\s):([^\s:]{0,64})$/;

let list = null;
// `{ composer, start, end, query, matches, highlighted, moved }` while the list is open. `moved`:
// an arrow key went through the list.
let open = null;
const watched = new WeakSet();

function close() {
  open = null;
  list?.remove();
}

function key(label) {
  return el("span", "custom-emoji-key", label);
}

function hint() {
  return el(
    "div",
    "custom-emoji-hint",
    key("↑↓"),
    "select",
    key("Tab"),
    key("Enter"),
    "insert",
    key("Esc"),
    "close",
  );
}

// Custom ones first, each part those that start with the query before those that hold it. Only a
// chat has custom ones: a channel post would go out with the plain `:name:`.
function matches(query, table, kind) {
  const custom = kind === "chat" ? customMatches(query).map((row) => ({ custom: row, code: row.name })) : [];
  const starts = [];
  const holds = [];
  for (const entry of query ? table : []) {
    const code = entry.codes.find((one) => one.startsWith(query));
    if (code) starts.push({ glyph: entry.glyph, code });
    else if (holds.length < LIMIT) {
      const held = entry.codes.find((one) => one.includes(query));
      if (held) holds.push({ glyph: entry.glyph, code: held });
    }
    if (starts.length >= LIMIT) break;
  }
  return [...custom, ...starts, ...holds].slice(0, LIMIT);
}

function row(match, index) {
  const picture = match.custom
    ? art(artUrl(match.custom.name), match.custom.name, "custom-emoji-row-art")
    : el("span", "custom-emoji-row-glyph", match.glyph);
  const aliasOf = match.custom?.alias_of ? el("span", "custom-emoji-row-alias", `:${match.custom.alias_of}:`) : null;
  const node = el(
    "div",
    index === open.highlighted ? "custom-emoji-row selected" : "custom-emoji-row",
    el("span", "custom-emoji-row-picture", picture),
    el("span", "custom-emoji-row-code", `:${match.code}:`),
    aliasOf,
  );
  node.setAttribute("role", "option");
  node.setAttribute("aria-selected", String(index === open.highlighted));
  // The box keeps focus.
  node.addEventListener("mousedown", (event) => event.preventDefault());
  node.addEventListener("click", () => {
    open.highlighted = index;
    pick();
  });
  return node;
}

function draw() {
  if (!open || open.matches.length === 0) return void list?.remove();
  if (!list) {
    list = el("div", "custom-emoji-typeahead");
    list.setAttribute("role", "listbox");
    list.setAttribute("aria-label", "Emoji");
  }
  const rows = el("div", "custom-emoji-rows", ...open.matches.map(row));
  list.replaceChildren(rows, hint());
  if (!list.isConnected) document.body.append(list);
  const box = (open.composer.input.closest(".composer-box") || open.composer.input).getBoundingClientRect();
  const width = list.getBoundingClientRect().width;
  // A phone has it across the screen (custom_emoji.css).
  list.style.left = PHONE.matches ? "" : `${Math.max(EDGE, Math.min(box.left, window.innerWidth - width - EDGE))}px`;
  list.style.bottom = `${window.innerHeight - box.top + GAP}px`;
  rows.children[open.highlighted]?.scrollIntoView({ block: "nearest" });
}

// The `:query` before the cursor, or null.
function queryAt(input) {
  if (input.selectionStart !== input.selectionEnd) return null;
  const before = input.value.slice(0, input.selectionStart);
  const found = QUERY.exec(before);
  if (!found || found[1].length > MAX_QUERY) return null;
  return { start: input.selectionStart - found[1].length - 1, end: input.selectionStart, query: found[1].toLowerCase() };
}

async function update(composer) {
  const at = queryAt(composer.input);
  if (!at) return close();
  const [, table] = await Promise.all([load(), at.query ? unicode() : []]);
  // Typing went on meanwhile.
  const now = queryAt(composer.input);
  if (!now || now.start !== at.start || now.end !== at.end || document.activeElement !== composer.input) return;
  const same = open && open.composer === composer && open.start === at.start && open.query === at.query;
  open = {
    composer,
    ...at,
    matches: matches(at.query, table, composer.kind),
    highlighted: same ? open.highlighted : 0,
    moved: same && open.moved,
  };
  if (open.matches.length === 0) return close();
  open.highlighted = Math.min(open.highlighted, open.matches.length - 1);
  draw();
}

function pick() {
  const { composer, start, end, matches: found, highlighted } = open;
  const match = found[highlighted];
  close();
  if (!match) return;
  const text = match.custom ? `:${target(match.custom.name)?.name || match.custom.name}: ` : match.glyph;
  const { input } = composer;
  input.setRangeText(text, start, end, "end");
  // Untrusted: the box keeps the draft, this list stays shut.
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.focus();
}

function keydown(event) {
  if (!open || !list?.isConnected || event.isComposing) return false;
  const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
  if (step) {
    const count = open.matches.length;
    open.highlighted = (open.highlighted + step + count) % count;
    open.moved = true;
    draw();
  } else if (event.key === "Tab" || event.key === "Enter") {
    // A lone `:` ends many a sentence ("Voici :"): Enter then sends it and Tab leaves the box.
    if (!open.query && !open.moved) {
      close();
      return false;
    }
    pick();
  } else if (event.key === "Escape") {
    close();
  } else {
    return false;
  }
  event.preventDefault();
  return true;
}

// Each call is guarded: composer.js runs the hooks as they are.
export const typeahead = {
  id: "custom-emoji",
  chat(composer) {
    try {
      close();
      if (watched.has(composer.input)) return;
      watched.add(composer.input);
      composer.input.addEventListener("blur", () => open?.composer === composer && close());
    } catch (error) {
      console.warn(error);
    }
  },
  input(composer, event) {
    try {
      if (!event.isTrusted) return close();
      update(composer).catch((error) => console.warn(error));
    } catch (error) {
      console.warn(error);
    }
  },
  keydown(composer, event) {
    try {
      return open?.composer === composer && keydown(event);
    } catch (error) {
      console.warn(error);
      return false;
    }
  },
};
