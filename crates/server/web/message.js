// One message of a chat or a channel (crates/app/src/views/message_row.rs): its row, bubble and
// reactions, and the menu of what can be done with it. `ctx` is where the message is shown:
// `{ chatId, message(id), refresh(), redraw(id) }`, and what else the owner of the list adds.
import { api } from "./api.js";
import { face } from "./avatar.js";
import { el, icon } from "./dom.js";
import { app, guard, messageActions, messageParts, reactionRenderers, shown } from "./registry.js";
import { renderSpans } from "./spans.js";
import { clock, dayLabel, sameDay } from "./time.js";
import { hint, menu, onLongPress } from "./ui.js";

const AVATAR_SIZE = 28;
const CORNER = 14;
const CORNER_SERIES = 4;
const SERIES_GAP_MS = 5 * 60 * 1000;
const SERIES_START_GAP = 8;
const SERIES_GAP = 2;
const IMAGE_MAX_WIDTH = 360;
const IMAGE_MAX_HEIGHT = 300;
const IMAGE_MIN_SIDE = 48;
const IMAGE_FALLBACK = [240, 160];
const SENDING = "Sending…";
const NAMES_SHOWN = 10;

const encode = encodeURIComponent;

function joins(a, b) {
  if (!a || !b || a.system || b.system) return false;
  const gap = new Date(b.at) - new Date(a.at);
  return (
    a.sender_id === b.sender_id &&
    a.own === b.own &&
    sameDay(new Date(a.at), new Date(b.at)) &&
    gap >= 0 &&
    gap < SERIES_GAP_MS
  );
}

// rows::bubble_corners: the corner on the sender's side tightens inside a series.
function corners(own, hasPrev, hasNext) {
  const joined = (yes) => (yes ? CORNER_SERIES : CORNER);
  return own
    ? [CORNER, joined(hasPrev), joined(hasNext), CORNER]
    : [joined(hasPrev), CORNER, CORNER, joined(hasNext)];
}

// What features draw at one place of a message.
function parts(place, message, ctx, bubble) {
  return shown(messageParts, message, ctx)
    .filter((part) => part.place === place)
    .map((part) => guard(() => part.draw(message, ctx, bubble)))
    .filter(Boolean);
}

function metaParts(message, ctx) {
  return [
    ...parts("meta", message, ctx),
    message.edited ? el("span", null, "Edited") : null,
    el("span", null, clock(new Date(message.at))),
  ];
}

// attachments::fit_image: within 360 x 300, never upscaled; 240 x 160 without a known size.
function fitImage(width, height) {
  if (!(width > 0 && height > 0)) return IMAGE_FALLBACK;
  const scale = Math.min(IMAGE_MAX_WIDTH / width, IMAGE_MAX_HEIGHT / height, 1);
  return [Math.round(Math.max(width * scale, IMAGE_MIN_SIDE)), Math.round(Math.max(height * scale, IMAGE_MIN_SIDE))];
}

function sizeImages(body, message) {
  const images = message.images || [];
  for (const image of body.querySelectorAll("img.inline-image")) {
    const found = images.find((entry) => image.src.endsWith(`/${encode(entry.id)}`));
    const [width, height] = fitImage(found && found.width, found && found.height);
    // Width and ratio, not height: a narrow phone bubble shrinks the picture, it does not crop it.
    image.style.width = `${width}px`;
    image.style.aspectRatio = `${width} / ${height}`;
    if (found && found.alt) image.alt = found.alt;
  }
}

async function react(message, reaction, ctx) {
  const path = `/api/chats/${encode(ctx.chatId)}/messages/${encode(message.id)}/reactions/${encode(reaction.emoji)}`;
  try {
    await api(reaction.mine ? "DELETE" : "PUT", path);
    ctx.refresh();
  } catch (error) {
    app.failed(error);
  }
}

// Over a pill: the emoji, a custom one's code, and who reacted with it.
function whoReacted(emoji, code, names) {
  const more = names.length - NAMES_SHOWN;
  return el(
    "span",
    "reaction-who",
    el("span", "reaction-who-emoji", emoji),
    code ? el("span", "reaction-who-code", `:${code}:`) : null,
    ...names.slice(0, NAMES_SHOWN).map((name) => el("span", null, name)),
    more > 0 ? el("span", null, `+${more} more`) : null,
  );
}

function reactions(message, ctx) {
  const line = el("div", "reactions");
  for (const reaction of message.reactions || []) {
    const custom = reactionRenderers.find((entry) => guard(() => entry.matches(reaction), false));
    const toggle = custom?.toggle ? (...args) => guard(() => custom.toggle(...args)) : react;
    const draw = () => (custom && guard(() => custom.draw(reaction, message, ctx))) || reaction.label || reaction.emoji;
    const pill = el(
      "button",
      reaction.mine ? "reaction mine" : "reaction",
      el("span", "reaction-emoji", draw()),
      el("span", "reaction-count", String(reaction.count)),
    );
    pill.type = "button";
    pill.disabled = !reaction.supported && !custom?.toggle;
    pill.setAttribute("aria-pressed", String(reaction.mine));
    pill.addEventListener("click", () => toggle(message, reaction, ctx));
    const names = reaction.names || [];
    if (names.length > 0) {
      pill.setAttribute("aria-label", `${reaction.label || reaction.emoji} ${reaction.count}: ${names.join(", ")}`);
      // The popup names a custom emoji: the browser's own tooltip would lie over it.
      pill.querySelector("img")?.removeAttribute("title");
      // An emoji without a name is labelled "custom emoji": no code to show.
      const code = custom && !reaction.label?.includes(" ") && reaction.label;
      hint(pill, () => whoReacted(draw(), code, names));
    }
    line.append(pill);
  }
  return line;
}

const labelOf = (action, message) => (typeof action.label === "function" ? action.label(message) : action.label);

// The bar over a hovered message (message_actions.rs): the quick actions, then the menu of all. On
// a touch screen a long press opens that menu.
function addActions(bubble, message, ctx) {
  const actions = shown(messageActions, message, ctx);
  if (actions.length === 0) return;
  const openMenu = (anchor) =>
    menu(
      anchor,
      shown(messageActions, message, ctx).map((action) =>
        action.node
          ? { node: (close) => action.node(message, ctx, close) }
          : {
              label: labelOf(action, message),
              icon: action.icon,
              danger: action.danger,
              run: () => action.run(message, ctx, bubble),
            },
      ),
    );
  const button = (label, glyph, onClick) => {
    const node = el("button", "message-tool", icon(glyph, 16));
    node.type = "button";
    node.title = label;
    node.setAttribute("aria-label", label);
    node.addEventListener("click", () => onClick(node));
    return node;
  };
  const quick = actions
    .filter((action) => action.quick)
    .map((action) => button(labelOf(action, message), action.icon, (node) => action.run(message, ctx, node)));
  bubble.append(el("div", "message-tools", ...quick, button("More options", "more_horiz", openMenu)));
  onLongPress(bubble, () => openMenu(bubble));
}

function bubbleOf(message, hasPrev, hasNext, ctx) {
  const node = el("div", "bubble");
  node.style.borderRadius = corners(message.own, hasPrev, hasNext).map((corner) => `${corner}px`).join(" ");
  // On its way to the server: nothing can be done with it yet, and features do not know it.
  if (message.sending) {
    node.classList.add("sending");
    node.append(el("div", "body", renderSpans(message.spans), el("span", "meta-room", SENDING)), el("span", "meta inline", SENDING));
    return node;
  }
  if (message.deleted) {
    node.classList.add("deleted");
    node.append(el("span", "tombstone", "This message has been deleted."), ...parts("deleted", message, ctx, node));
    return node;
  }
  const body = el("div", "body", renderSpans(message.spans));
  sizeImages(body, message);
  node.append(body);
  body.before(...parts("top", message, ctx, node));
  const bottom = parts("bottom", message, ctx, node);
  if (bottom.length > 0 || (message.reactions && message.reactions.length > 0)) {
    const meta = el("span", "meta", ...metaParts(message, ctx));
    node.append(...bottom, el("div", "reaction-line", reactions(message, ctx), meta));
  } else {
    // Room at the end of the last line, so the time sits beside the text, not over it.
    body.append(el("span", "meta-room", ...metaParts(message, ctx)));
    node.append(el("span", "meta inline", ...metaParts(message, ctx)));
  }
  addActions(node, message, ctx);
  return node;
}

function messageRow(message, hasPrev, hasNext, ctx) {
  const bubble = bubbleOf(message, hasPrev, hasNext, ctx);
  const under = message.sending ? [] : parts("under", message, ctx, bubble);
  if (message.own) return el("div", "own", el("div", "own-column", bubble, ...under));
  const lead = el("div", "lead");
  const column = el("div", "column");
  if (!hasPrev) {
    lead.append(face(message.sender_id, message.sender_name, AVATAR_SIZE));
    column.append(el("div", "author", message.sender_name || ""));
  }
  column.append(bubble, ...under);
  return el("div", "others", lead, column);
}

function timelineRow(message, hasPrev, hasNext, day, ctx) {
  const row = el("div", "msg-row");
  if (day !== null) row.append(el("div", "day-separator", el("span", null, day)));
  if (message.system) {
    row.append(el("div", "system-line", message.system), ...parts("system", message, ctx));
    return row;
  }
  const body = messageRow(message, hasPrev, hasNext, ctx);
  body.style.paddingTop = `${hasPrev ? SERIES_GAP : SERIES_START_GAP}px`;
  row.append(body);
  return row;
}

// `messages`, oldest first, as items for `keyedChildren` of dom.js, by message id.
export function messageItems(messages, ctx) {
  return messages.map((message, index) => {
    const previous = messages[index - 1];
    const at = new Date(message.at);
    const day = !previous || !sameDay(new Date(previous.at), at) ? dayLabel(at) : null;
    const shows = [message, joins(previous, message), joins(message, messages[index + 1]), day];
    return { id: message.id, shown: shows, build: () => timelineRow(...shows, ctx) };
  });
}
