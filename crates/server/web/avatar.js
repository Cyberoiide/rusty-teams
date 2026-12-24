// Avatars as the desktop app draws them (crates/app/src/views/avatar.rs): a stored photo, else
// initials on one of the six --avatar-<n> colors, picked by the same FNV-1a hash of the user id.
import { el, icon } from "./dom.js";
import { faces } from "./registry.js";

const PALETTE_LENGTH = 6; // --avatar-0 … --avatar-5 in theme.css
const INITIALS_RATIO = 0.36;
const PAIR_INITIALS_RATIO = 0.42;
const PAIR_RATIO = 24 / 36;
const PAIR_RING = 2;
const ICON_RATIO = 0.5;

// Photo addresses the server answered 404 for, so the page does not ask again.
const missing = new Set();
// One question per photo, however many rows show it.
const asking = new Set();
// The browser keeps the 404 of a person Teams has no photo of: an address that was missing when
// new photos came gets a new query, so it is asked again past that.
const retried = new Map();
let round = 0;

// The server has new photos: ask again.
export function forgetMissing() {
  round += 1;
  for (const src of missing) retried.set(src, round);
  missing.clear();
}

export function paletteIndex(key) {
  let hash = 0x811c9dc5;
  for (const byte of new TextEncoder().encode(key)) {
    hash ^= byte;
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return hash % PALETTE_LENGTH;
}

export function initials(name) {
  const words = (name || "").split(/[^\p{L}\p{N}]+/u).filter(Boolean);
  if (words.length === 0) return "?";
  const letters =
    words.length === 1
      ? Array.from(words[0]).slice(0, 2)
      : [Array.from(words[0])[0], Array.from(words[words.length - 1])[0]];
  return letters.join("").toUpperCase();
}

function disc(size) {
  const node = el("span", "avatar");
  node.style.width = `${size}px`;
  node.style.height = `${size}px`;
  return node;
}

function photo(node, src) {
  if (missing.has(src)) return;
  const again = retried.get(src);
  const address = again ? `${src}${src.includes("?") ? "&" : "?"}v=${again}` : src;
  const image = el("img", "photo");
  image.alt = "";
  image.decoding = "async";
  image.addEventListener("load", () => image.classList.add("ready"));
  image.addEventListener("error", () => {
    image.remove();
    if (asking.has(src)) return;
    asking.add(src);
    // A dropped connection on a phone is not a missing photo: only a 404 is remembered. A GET,
    // which the browser answers from the 404 it kept.
    fetch(address, { credentials: "same-origin" })
      .then((response) => response.status === 404 && missing.add(src))
      .catch(() => {})
      .finally(() => asking.delete(src));
  });
  image.src = address;
  node.append(image);
}

function initialsDisc(name, key, size, ratio) {
  const node = disc(size);
  node.style.background = `var(--avatar-${paletteIndex(key)})`;
  node.style.fontSize = `${Math.round(size * ratio)}px`;
  node.append(initials(name));
  return node;
}

// One person: their photo when the server has one, initials until then.
export function face(userId, name, size, ratio = INITIALS_RATIO) {
  const node = initialsDisc(name, userId || name || "", size, ratio);
  if (!userId) return node;
  photo(node, `/api/avatars/${encodeURIComponent(userId)}`);
  return faces.reduce((drawn, entry) => entry.draw(drawn, userId, size), node);
}

function iconDisc(name, size, className) {
  const node = disc(size);
  node.classList.add(className);
  node.append(icon(name, Math.round(size * ICON_RATIO)));
  return node;
}

// The avatar of a chat (sidebar_model::avatar_for). The second face of a pair sits in a ring
// of the background behind it, `--ring` in app.css.
export function chatAvatar(chat, size) {
  if ((chat.kind || "").toLowerCase() === "meeting") return iconDisc("calendar_month", size, "meeting");
  if (chat.muted) return iconDisc("notifications_off", size, "muted");
  if (chat.picture) {
    const node = initialsDisc(chat.title, chat.id, size, INITIALS_RATIO);
    photo(node, chat.picture);
    return node;
  }
  const members = chat.members || [];
  if ((chat.kind || "").toLowerCase() === "oneonone" || members.length < 2) {
    const first = members[0];
    return first ? face(first.id, first.name, size) : face(null, chat.title, size);
  }
  const small = Math.round(size * PAIR_RATIO);
  const pair = el("span", "avatar-pair");
  pair.style.width = `${size}px`;
  pair.style.height = `${size}px`;
  const lead = face(members[0].id, members[0].name, small, PAIR_INITIALS_RATIO);
  lead.classList.add("pair-first");
  const ring = el("span", "pair-ring", face(members[1].id, members[1].name, small - 2 * PAIR_RING, PAIR_INITIALS_RATIO));
  ring.style.width = `${small}px`;
  ring.style.height = `${small}px`;
  pair.append(lead, ring);
  return pair;
}
