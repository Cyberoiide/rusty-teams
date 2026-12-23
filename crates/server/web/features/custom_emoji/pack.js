// The user's own emoji (GET /api/custom-emoji) and the Unicode emoji table, each fetched once and
// kept here for the other files of this feature.
import { api } from "../../api.js";
import { el } from "../../dom.js";
import { app, guard } from "../../registry.js";

// crates/server/src/web/features/custom_emoji.rs: the name rule and the limits of the art.
export const NAME = /^[a-z0-9][a-z0-9_+-]{0,63}$/;
export const MAX_BYTES = 128 * 1024;
export const TYPES = ["image/png", "image/jpeg", "image/gif", "image/webp"];
export const SAID = {
  name: "An emoji name may hold lowercase letters, numbers, dashes and underscores.",
  taken: "If your emoji name is taken, choose another.",
  type: "An emoji must be a PNG, JPEG, GIF or WebP image.",
  weight: "An emoji must be 128 KB or smaller.",
};
export const ONLY_HERE = "Custom reactions show only in this app and teams-lite";
// A failed load is tried again after this long, not at every row that asks.
const RETRY_MS = 30000;

let rows = [];
let loading = null;
let failedAt = 0;
const listeners = new Set();

function fetchPack() {
  loading = api("GET", "/api/custom-emoji")
    .then((answer) => {
      rows = Array.isArray(answer?.emoji) ? answer.emoji : [];
      for (const listener of listeners) guard(listener);
      return rows;
    })
    .catch((error) => {
      loading = null;
      failedAt = Date.now();
      app.failed(error);
      return rows;
    });
  return loading;
}

// The pack, fetched the first time.
export function load() {
  if (loading) return loading;
  if (Date.now() - failedAt < RETRY_MS) return Promise.resolve(rows);
  return fetchPack();
}

// After an add or a delete.
export const reload = fetchPack;

export const pack = () => rows;
export const find = (name) => rows.find((row) => row.name === name);
// The row with the art: an alias points at it.
export const target = (name) => {
  const row = find(name);
  return row && row.alias_of ? find(row.alias_of) : row;
};
export const aliasesOf = (name) => rows.filter((row) => row.alias_of === name).map((row) => row.name);
export const artUrl = (name) => `/api/custom-emoji/${encodeURIComponent(name)}/art`;

// `run()` after each load of the pack. Returns what stops it.
export function onChange(run) {
  listeners.add(run);
  return () => listeners.delete(run);
}

// The picture of `name`, or its `:name:` while it cannot be drawn.
export function art(src, name, className) {
  const code = name ? `:${name}:` : "custom emoji";
  if (typeof src !== "string" || !src.startsWith("/api/")) return el("span", `${className} custom-emoji-text`, code);
  const node = el("img", className);
  node.alt = code;
  node.title = code;
  node.src = src;
  node.addEventListener("error", () => node.replaceWith(el("span", `${className} custom-emoji-text`, code)));
  return node;
}

let table = null;

// crates/app/assets/emoji/emoji-en.tsv: `{ glyph, codes, words }`, in the file's order.
export function unicode() {
  if (!table) {
    table = fetch("/data/emoji-en.tsv", { credentials: "same-origin" })
      .then((response) => {
        if (!response.ok) throw new Error(`GET /data/emoji-en.tsv: ${response.status}`);
        return response.text();
      })
      .then((text) =>
        text
          .split("\n")
          .map((line) => line.split("\t"))
          .filter(([glyph, codes]) => glyph && codes)
          .map(([glyph, codes, words = ""]) => ({ glyph, codes: codes.split(" "), words: words.toLowerCase() })),
      )
      .catch((error) => {
        table = null;
        app.failed(error);
        return [];
      });
  }
  return table;
}

// The pack's names that hold `query`: those it starts first, aliases included.
export function customMatches(query) {
  const starts = rows.filter((row) => row.name.startsWith(query));
  const holds = rows.filter((row) => !row.name.startsWith(query) && row.name.includes(query));
  return [...starts, ...holds];
}

// A name field and the line under it that says what is wrong.
export function nameField(value = "") {
  const input = el("input", "custom-emoji-name custom-emoji-field");
  input.type = "text";
  input.value = value;
  input.placeholder = "Name";
  input.setAttribute("aria-label", "Name");
  input.autocapitalize = "off";
  input.spellcheck = false;
  const problem = el("p", "custom-emoji-problem");
  problem.setAttribute("role", "alert");
  return { input, problem };
}

// The checks the server makes again; `problem` says the first that fails.
export function nameAllowed(name, problem) {
  problem.textContent = !NAME.test(name) ? SAID.name : find(name) ? SAID.taken : "";
  return problem.textContent === "";
}

// The server's sentence of a refused add goes under the form; any other failure to the dialog.
export function refusal(error, problem) {
  if (error.status !== 400 || !error.code) throw error;
  problem.textContent = error.code;
  return false;
}
