// The fun picker on the "mood" button (desktop fun_picker.rs): Emoji, GIF and Sticker tabs. The
// Emoji tab hands over to the shared emoji picker. A GIF or a sticker becomes a chip over the text,
// sent with the message; picking one never sends.
import { api } from "../../api.js";
import { el } from "../../dom.js";
import { app, composerButtons, guard } from "../../registry.js";
import { popup } from "../../ui.js";
import { pickEmoji } from "../custom_emoji/picker.js";
import { addObject } from "./attachments.js";
import { TOUCH, fill, inChat, textButton } from "./shared.js";

const LABEL = "Emoji, GIFs and Stickers";
const SEARCH_MS = 300;
// RemoteImage::sticker of the desktop.
const STICKER_SIZE = 250;
const TABS = [
  { id: "emoji", label: "Emoji" },
  { id: "gif", label: "GIF" },
  { id: "sticker", label: "Sticker" },
];

// GIFs and stickers come through the server, which fetches only their own hosts.
export const funImage = (url) => `/api/fun-image?u=${encodeURIComponent(url)}`;

// The tab the picker opened on last, of the two it shows itself.
let lastTab = "gif";

function tile(className, url, title, run) {
  const picture = el("img", "composer-fun-image");
  picture.src = funImage(url);
  picture.alt = title || "";
  picture.loading = "lazy";
  const button = textButton(className, picture, run);
  button.title = title || "";
  return button;
}

function searchBox(placeholder, value, onSearch) {
  const input = el("input", "composer-fun-search");
  input.type = "search";
  input.placeholder = placeholder;
  input.setAttribute("aria-label", placeholder);
  input.value = value;
  let timer = null;
  input.addEventListener("input", () => {
    clearTimeout(timer);
    timer = setTimeout(() => onSearch(input.value.trim()), SEARCH_MS);
  });
  // Enter searches now. It never reaches the message box.
  input.addEventListener("keydown", (event) => {
    if (event.key !== "Enter") return;
    event.preventDefault();
    clearTimeout(timer);
    onSearch(input.value.trim());
  });
  return input;
}

function gifTab(composer, close, query) {
  const grid = el("div", "composer-fun-gifs");
  const note = el("p", "composer-fun-note");
  let asked = 0;
  async function search(q) {
    const mine = ++asked;
    note.textContent = "";
    let gifs;
    try {
      gifs = await api("GET", `/api/gifs?q=${encodeURIComponent(q)}`);
    } catch (error) {
      if (mine !== asked) return;
      grid.replaceChildren();
      note.textContent = error.code === "gifs off" ? "GIFs are turned off in your organization." : "GIFs couldn't be loaded.";
      if (error.code !== "gifs off") app.failed(error);
      return;
    }
    if (mine !== asked) return;
    note.textContent = gifs.length > 0 ? "" : q ? fill('No GIFs for "%{query}"', { query: q }) : "No GIFs found";
    grid.replaceChildren(
      ...gifs.map((gif) => {
        const button = tile("composer-fun-gif", gif.preview, gif.title, () => {
          close();
          const object = { kind: "gif", url: gif.url, title: gif.title, width: gif.width, height: gif.height };
          guard(() => addObject(composer, object, funImage(gif.preview)));
        });
        if (gif.preview_width && gif.preview_height) button.style.aspectRatio = `${gif.preview_width} / ${gif.preview_height}`;
        return button;
      }),
    );
  }
  const input = searchBox("Search GIFs", query, search);
  search(query);
  return { node: el("div", "composer-fun-pane", input, note, grid, el("div", "composer-fun-footer", "Powered by GIPHY")), input };
}

function stickerTab(composer, close) {
  const categories = el("div", "composer-fun-categories");
  categories.setAttribute("role", "tablist");
  const grid = el("div", "composer-fun-stickers");
  const note = el("p", "composer-fun-note");
  let asked = 0;
  let found = { categories: [], stickers: [] };
  let category = null;
  let query = "";

  function draw() {
    categories.hidden = query !== "";
    categories.replaceChildren(
      ...found.categories.map((entry) => {
        const button = textButton(entry.id === category ? "composer-fun-category composer-on" : "composer-fun-category", entry.label, () => {
          category = entry.id;
          draw();
        });
        button.setAttribute("aria-pressed", String(entry.id === category));
        return button;
      }),
    );
    const shown = query ? found.stickers : found.stickers.filter((sticker) => sticker.category === category);
    note.textContent = shown.length > 0 || !query ? "" : fill('No stickers for "%{query}"', { query });
    grid.replaceChildren(
      ...shown.map((sticker) =>
        tile("composer-fun-sticker", sticker.url, sticker.name, () => {
          close();
          const object = { kind: "sticker", url: sticker.url, title: sticker.name, width: STICKER_SIZE, height: STICKER_SIZE };
          guard(() => addObject(composer, object, funImage(sticker.url)));
        }),
      ),
    );
  }

  async function search(q) {
    const mine = ++asked;
    try {
      const answer = await api("GET", `/api/stickers?q=${encodeURIComponent(q)}`);
      if (mine !== asked) return;
      found = { categories: answer.categories || [], stickers: answer.stickers || [] };
      query = q;
      if (!found.categories.some((entry) => entry.id === category)) category = found.categories[0]?.id ?? null;
      draw();
    } catch (error) {
      if (mine !== asked) return;
      note.textContent = "Stickers couldn't be loaded.";
      app.failed(error);
    }
  }
  const input = searchBox("Search stickers", "", search);
  search("");
  return { node: el("div", "composer-fun-pane", input, categories, note, grid), input };
}

// Opens on `tab` ("gif" or "sticker"; "emoji" goes to the emoji picker), searching `query`.
export function openFun(composer, anchor, { tab = lastTab, query = "" } = {}) {
  if (tab === "emoji") return emoji(composer, anchor);
  const tabs = el("div", "composer-fun-tabs");
  tabs.setAttribute("role", "tablist");
  const pane = el("div", "composer-fun-body");
  const content = el("div", "composer-fun", tabs, pane);
  let close = () => {};
  function show(id) {
    if (id === "emoji") {
      close();
      return emoji(composer, anchor);
    }
    lastTab = id;
    tabs.replaceChildren(
      ...TABS.map((entry) => {
        const button = textButton(entry.id === id ? "composer-fun-tab composer-on" : "composer-fun-tab", entry.label, () => show(entry.id));
        button.setAttribute("role", "tab");
        button.setAttribute("aria-selected", String(entry.id === id));
        return button;
      }),
    );
    const made = id === "gif" ? gifTab(composer, () => close(), query) : stickerTab(composer, () => close());
    query = "";
    pane.replaceChildren(made.node);
    // Not on a touch screen, where it would bring up the keyboard over the picker.
    if (content.isConnected && !TOUCH.matches) made.input.focus();
  }
  show(tab);
  close = popup(anchor, content, () => composer.input.focus());
  if (!TOUCH.matches) pane.querySelector("input")?.focus();
}

async function emoji(composer, anchor) {
  const picked = await pickEmoji(anchor);
  if (!picked) return;
  if (picked.glyph) composer.insert(picked.glyph);
  else if (picked.custom) composer.insert(`:${picked.custom}:`);
}

composerButtons.push({
  id: "fun",
  order: 120,
  label: LABEL,
  icon: "mood",
  visible: inChat,
  run: (composer, button) => openFun(composer, button),
});
