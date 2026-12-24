// The emoji picker, for reactions and for the message box (crates/app/src/views/reaction_picker.rs):
// a search, the user's own emoji, then every Unicode emoji.
import { api, sendId } from "../../api.js";
import { el } from "../../dom.js";
import { popup } from "../../ui.js";
import { ONLY_HERE, aliasesOf, art, artUrl, load, pack, unicode } from "./pack.js";

const encode = encodeURIComponent;
// A finger came to pick, not to type: the keyboard would cover half the emoji.
const TOUCH = window.matchMedia("(pointer: coarse)");

// Reacts to a message with `name` of the user's pack: the server uploads its art to the chat.
export function reactWithCustom(chatId, messageId, name) {
  const path = `/api/chats/${encode(chatId)}/messages/${encode(messageId)}/custom-reactions`;
  return api("PUT", path, { name, id: sendId() });
}

function group(title, grid, note) {
  return el("section", "custom-emoji-group", el("h3", "custom-emoji-group-title", title), grid, note);
}

// `{ glyph }`, or `{ custom: name }` for one of the user's own pack (an alias gives the emoji it
// points at), or `null` when it is closed.
export function pickEmoji(anchor) {
  return new Promise((resolve) => {
    let picked = null;
    const choose = (value) => {
      picked = value;
      close();
    };
    const button = (content, label, value) => {
      const node = el("button", "emoji-choice", content);
      node.type = "button";
      node.title = label;
      node.setAttribute("aria-label", label);
      node.addEventListener("click", () => choose(value));
      return node;
    };
    const search = el("input", "custom-emoji-search custom-emoji-field");
    search.type = "search";
    search.placeholder = "Search emoji";
    search.setAttribute("aria-label", "Search emoji");
    const customGrid = el("div", "custom-emoji-grid");
    const custom = group("Custom", customGrid, el("p", "custom-emoji-note", ONLY_HERE));
    const unicodeGrid = el("div", "custom-emoji-grid");
    const unicodeTitle = el("h3", "custom-emoji-group-title", "Emoji");
    const empty = el("p", "custom-emoji-empty", "No emoji found");
    const body = el(
      "div",
      "custom-emoji-picker",
      search,
      el("div", "custom-emoji-groups", custom, el("section", "custom-emoji-group", unicodeTitle, unicodeGrid), empty),
    );
    // One button per emoji, made once: a search only hides some.
    let customButtons = [];
    let unicodeButtons = [];

    function filter() {
      const typed = search.value.trim().toLowerCase();
      let shown = 0;
      for (const { node, words } of [...customButtons, ...unicodeButtons]) {
        node.hidden = typed !== "" && !words.includes(typed);
        if (!node.hidden) shown += 1;
      }
      custom.hidden = !customButtons.some(({ node }) => !node.hidden);
      unicodeTitle.textContent = typed ? "Results" : "Emoji";
      unicodeTitle.hidden = !unicodeButtons.some(({ node }) => !node.hidden);
      empty.hidden = shown > 0 || unicodeButtons.length === 0;
    }

    function drawCustom() {
      customButtons = pack()
        .filter((row) => !row.alias_of)
        .map((row) => ({
          node: button(art(artUrl(row.name), row.name, "custom-emoji-choice-art"), `:${row.name}:`, { custom: row.name }),
          words: [row.name, ...aliasesOf(row.name)].join(" "),
        }));
      customGrid.replaceChildren(...customButtons.map(({ node }) => node));
      filter();
    }

    search.addEventListener("input", filter);
    // Enter goes to the first result, not picks it: a reaction is sent only on a press of its button.
    search.addEventListener("keydown", (event) => {
      // An Enter that ends an IME composition, which Safari sends after it with key code 229.
      if (event.key !== "Enter" || event.isComposing || event.keyCode === 229) return;
      event.preventDefault();
      body.querySelector(".emoji-choice:not([hidden])")?.focus();
    });
    drawCustom();
    const close = popup(anchor, body, () => resolve(picked));
    // The dialog gives its first field the focus by itself.
    if (TOUCH.matches) search.blur();
    else search.focus();
    load().then(drawCustom, () => {});
    unicode().then((table) => {
      unicodeButtons = table.map((entry) => ({
        node: button(entry.glyph, `:${entry.codes[0]}:`, { glyph: entry.glyph }),
        words: `${entry.codes.join(" ")}|${entry.words}`,
      }));
      unicodeGrid.replaceChildren(...unicodeButtons.map(({ node }) => node));
      filter();
    }, () => {});
  });
}
