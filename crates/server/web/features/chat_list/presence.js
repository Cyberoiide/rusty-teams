// Presence dots (views/avatar.rs with_presence): every face gets a dot for its user, which the CSS
// shows only on a one-on-one row, the own avatar and this feature's people lists. A live
// `presence` event fetches `/api/presence` again and the dots change in place.
import { api } from "../../api.js";
import { el } from "../../dom.js";
import { app, faces, guard, live } from "../../registry.js";

const REFETCH_MS = 1000;
// avatar.rs presence_size: 0.38 of the avatar, 10 to 15 px.
const DOT_RATIO = 0.38;
const DOT_MIN = 10;
const DOT_MAX = 15;

// User id to "available", "busy", "dnd", "away", "offline", "oof" or "unknown".
const known = new Map();
let timer = null;

// A status glyph, coloured by `data-presence` in chat_list.css.
export function statusGlyph(kind, size) {
  const node = el("span", "chat-list-glyph");
  node.dataset.presence = kind || "";
  node.style.width = `${size}px`;
  node.style.height = `${size}px`;
  return node;
}

function withDot(face, userId, size) {
  const outer = Math.min(DOT_MAX, Math.max(DOT_MIN, Math.round(size * DOT_RATIO)));
  const dot = el("span", "chat-list-dot", statusGlyph(known.get(userId), outer));
  dot.dataset.user = userId;
  const node = el("span", "chat-list-face", face, dot);
  node.style.width = `${size}px`;
  node.style.height = `${size}px`;
  return node;
}

faces.push({ id: "presence", draw: (face, userId, size) => guard(() => withDot(face, userId, size), face) });

export async function refreshPresence() {
  try {
    const answer = await api("GET", "/api/presence");
    known.clear();
    for (const [id, kind] of Object.entries(answer || {})) known.set(id, kind);
    for (const dot of document.querySelectorAll(".chat-list-dot")) {
      dot.firstChild.dataset.presence = known.get(dot.dataset.user) || "";
    }
  } catch (error) {
    app.failed(error);
  }
}

// Several changes come in a burst: one fetch for them.
live.push({
  id: "presence",
  type: "presence",
  handle() {
    clearTimeout(timer);
    timer = setTimeout(refreshPresence, REFETCH_MS);
  },
});
// The page is (signed in) again, or was away: what it knows may be old.
live.push({ id: "presence-status", type: "status", handle: refreshPresence });
live.push({ id: "presence-resync", type: "resync", handle: refreshPresence });
