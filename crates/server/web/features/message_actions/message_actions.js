// What can be done with one message (crates/app/src/views/message_actions.rs): react, reply with
// a quote, forward, copy, save, pin, edit, mark as unread, translate, delete with Undo; the read
// receipt of an own message, and who is typing. On a phone a long press opens the same menu, and
// "Copy text" stands in for selecting text in the bubble. Every write is one tap on its own item;
// forward and delete ask first.
import { api, sendId } from "../../api.js";
import { el, icon } from "../../dom.js";
import { app, composerHooks, live, messageActions, messageParts, strips } from "../../registry.js";
import { renderSpans } from "../../spans.js";
import { confirm, pickChats, toast } from "../../ui.js";
import { pickEmoji, reactWithCustom } from "../custom_emoji/picker.js";

// teams_core::NOTES_CHAT_ID: its link needs the own object id, which the page does not have.
const NOTES_CHAT = "48:notes";
const LINK_HOST = "https://teams.microsoft.com";
const MAX_FORWARD = 5;
const EXCERPT_CHARS = 90;
// Typing is told at most this often, and shows this long without a new signal (src: TYPING_SHOWN).
const TYPING_EVERY_MS = 5000;
const TYPING_SHOWN_MS = 22000;
const STATE_KEPT_MS = 2000;

const encode = encodeURIComponent;
const path = (ctx, message, rest = "") =>
  `/api/chats/${encode(ctx.chatId)}/messages/${encode(message.id)}${rest}`;
// Chats only: channels draw their posts with message.js too, and have links and pins of their own.
const inChat = (ctx) => Boolean(app.chat && app.chat(ctx.chatId));
const written = (message) => !message.deleted && !message.system;
const boxHere = (ctx) => Boolean(app.composer) && app.composer.chatId === ctx.chatId;

// A write that did not work: the page logs it, the user is told.
function notDone(error) {
  app.failed(error);
  toast(error && error.status === 503 ? "Not done: Teams is not signed in." : "That did not work. Try again.");
}

// The first line of what the message says, for the line over the box.
function excerpt(message) {
  const line = (message.copy_text || "").split("\n").find((text) => text.trim()) || "";
  return line.length > EXCERPT_CHARS ? `${line.slice(0, EXCERPT_CHARS - 1)}…` : line;
}

// teams_core::chat_message_link (src/web/features/message_actions.rs pins the result).
export function messageLink(chatId, messageId) {
  return `${LINK_HOST}/l/message/${chatId}/${messageId}?context=${encode(JSON.stringify({ contextType: "chat" }))}`;
}

// In the tap's own turn: Safari copies nothing after an await. Plain http has no clipboard API.
function copy(text, said) {
  let copied = false;
  try {
    if (navigator.clipboard && window.isSecureContext) {
      navigator.clipboard.writeText(text).then(
        () => toast(said),
        () => toast(copyByHand(text) ? said : "Could not copy."),
      );
      return;
    }
    copied = copyByHand(text);
  } catch {
    copied = false;
  }
  toast(copied ? said : "Could not copy.");
}

function copyByHand(text) {
  const area = el("textarea", "message-actions-clipboard");
  area.value = text;
  area.readOnly = true;
  document.body.append(area);
  area.select();
  let done = false;
  try {
    done = document.execCommand("copy");
  } catch {
    done = false;
  }
  area.remove();
  return done;
}

async function react(message, ctx, anchor) {
  const picked = await pickEmoji(anchor);
  if (!picked) return;
  try {
    if (picked.glyph) {
      const mine = (message.reactions || []).some((reaction) => reaction.emoji === picked.glyph && reaction.mine);
      await api(mine ? "DELETE" : "PUT", path(ctx, message, `/reactions/${encode(picked.glyph)}`));
    } else if (picked.custom) {
      // As with any emoji: picked a second time, it is taken back.
      const mine = (message.reactions || []).find((reaction) => reaction.mine && reaction.custom && reaction.label === picked.custom);
      if (mine) await api("DELETE", path(ctx, message, "/custom-reactions"), { key: mine.emoji });
      else await reactWithCustom(ctx.chatId, message.id, picked.custom);
    }
    ctx.refresh();
  } catch (error) {
    // No login, no request to Teams; else only an answer with the server's own code says it is not set.
    const stopped = error.name === "AuthError" || error.name === "LoginExpired";
    if (stopped || (error.code && error.status !== 504)) notDone(error);
    else {
      app.failed(error);
      toast("The reaction may or may not have changed: check before trying again.");
    }
  }
}

function reply(message, ctx) {
  if (!boxHere(ctx)) return;
  const name = message.own ? (app.me && app.me.name) || "yourself" : message.sender_name || "Unknown";
  app.composer.setMode({
    title: `Replying to ${name}`,
    preview: excerpt(message),
    async submit(payload) {
      await api("POST", path(ctx, message, "/reply"), payload);
      ctx.refresh();
    },
  });
}

async function edit(message, ctx) {
  let source;
  try {
    source = await api("GET", path(ctx, message, "/source"));
  } catch (error) {
    notDone(error);
    return;
  }
  if (!source.editable) {
    toast("Edit this in Teams: this app cannot keep all that this message holds.");
    return;
  }
  if (!boxHere(ctx)) return;
  app.composer.setMode({
    title: "Editing message",
    preview: excerpt(message),
    initialText: source.text,
    async submit(payload) {
      await api("PATCH", path(ctx, message), payload);
      ctx.refresh();
    },
  });
}

async function forward(message, ctx) {
  const picked = await pickChats({ title: "Forward this message", action: "Forward", max: MAX_FORWARD });
  if (!picked || picked.length === 0) return;
  const title = (id) => picked.find((chat) => chat.id === id)?.title || "a chat";
  const names = picked.map((chat) => chat.title || "a chat").join(", ");
  const yes = await confirm({ title: "Forward this message?", text: `To: ${names}`, action: "Forward" });
  if (!yes) return;
  try {
    const answer = await api("POST", path(ctx, message, "/forward"), { targets: picked.map((chat) => chat.id), id: sendId() });
    const said = [];
    if (answer.sent.length > 0) said.push(`Forwarded to ${answer.sent.map(title).join(", ")}.`);
    if (answer.not_sent.length > 0) said.push(`Not forwarded to ${answer.not_sent.map(title).join(", ")}.`);
    if (answer.maybe.length > 0) said.push(`Maybe forwarded to ${answer.maybe.map(title).join(", ")}: check before trying again.`);
    toast(said.join(" "));
  } catch (error) {
    // Only these answers come before anything goes out; after any other the server may be
    // forwarding still.
    if ([400, 401, 403, 404, 503].includes(error.status)) notDone(error);
    else {
      app.failed(error);
      toast("Maybe forwarded: check the chats before trying again.");
    }
  }
}

async function restore(message, ctx) {
  try {
    await api("POST", path(ctx, message, "/restore"));
    ctx.refresh();
  } catch (error) {
    notDone(error);
  }
}

async function remove(message, ctx) {
  const yes = await confirm({
    title: "Delete this message?",
    text: "It is deleted for everyone in this chat. You can undo it.",
    action: "Delete",
    danger: true,
  });
  if (!yes) return;
  try {
    await api("DELETE", path(ctx, message));
    ctx.refresh();
    toast("Message deleted", { label: "Undo", run: () => restore(message, ctx) });
  } catch (error) {
    notDone(error);
  }
}

// The marks as unread under way, by chat: `{ running, worked, before, here }`. Only when the last
// of them is answered and none worked may the chat be read again.
const unreadMarks = new Map();

async function markUnread(message, ctx) {
  const chatId = ctx.chatId;
  // First: the server's news of the change would have the open chat marked read again.
  const here = app.conversation.current() === chatId;
  // Unread already from an earlier mark that worked: a failure here leaves that one alone.
  const before = here && app.conversation.keepUnread();
  let mark = unreadMarks.get(chatId);
  if (!mark) unreadMarks.set(chatId, (mark = { running: 0, worked: false, before, here }));
  if (here && !mark.here) {
    mark.before = before;
    mark.here = true;
  }
  mark.running += 1;
  try {
    await api("POST", path(ctx, message, "/unread"));
    mark.worked = true;
    app.refreshList();
  } catch (error) {
    notDone(error);
  } finally {
    mark.running -= 1;
  }
  if (mark.running > 0) return;
  unreadMarks.delete(chatId);
  // Not for another chat opened meanwhile.
  if (!mark.worked && mark.here && !mark.before && app.conversation.current() === chatId) app.conversation.keepUnread(false);
}

// Saved and pinned, asked once for the lines of one menu.
const states = new Map();
function stateOf(message, ctx) {
  const key = `${ctx.chatId}\n${message.id}`;
  if (!states.has(key)) {
    states.set(key, api("GET", path(ctx, message, "/state")).catch(() => ({})));
    setTimeout(() => states.delete(key), STATE_KEPT_MS);
  }
  return states.get(key);
}

// A menu line that says "Save" or "Unsave" once Teams said which: until then it waits, disabled.
function toggleLine(message, ctx, close, { field, rest, off, on }) {
  const glyph = el("span", "message-actions-glyph", icon(off.icon, 16));
  const label = el("span", "menu-label", off.label);
  const line = el("button", "menu-item", glyph, label);
  line.type = "button";
  line.setAttribute("role", "menuitem");
  line.disabled = true;
  let set = false;
  stateOf(message, ctx).then((known) => {
    set = known?.[field] === true;
    const shown = set ? on : off;
    glyph.replaceChildren(icon(shown.icon, 16));
    label.textContent = shown.label;
    line.disabled = false;
  });
  line.addEventListener("click", async () => {
    close();
    try {
      await api(set ? "DELETE" : "PUT", path(ctx, message, rest));
    } catch (error) {
      notDone(error);
    }
  });
  return line;
}

// What a translation shows, by chat and message: `{ state: "working" | "done" | "failed", spans, original }`.
const translations = new Map();
const translationKey = (ctx, message) => `${ctx.chatId}\n${message.id}`;

async function translate(message, ctx) {
  const key = translationKey(ctx, message);
  const known = translations.get(key);
  if (known && known.state === "working") return;
  if (known && known.state === "done") {
    known.original = !known.original;
    ctx.redraw(message.id);
    return;
  }
  translations.set(key, { state: "working" });
  ctx.redraw(message.id);
  try {
    const answer = await api("GET", path(ctx, message, "/translation"));
    translations.set(key, { state: "done", spans: answer.spans, original: false });
  } catch (error) {
    app.failed(error);
    translations.set(key, { state: "failed" });
  }
  ctx.redraw(message.id);
}

function linkButton(label, run) {
  const button = el("button", "message-actions-link", label);
  button.type = "button";
  button.addEventListener("click", run);
  return button;
}

// translation_line.rs: the translated text in place of the body, and a line to switch.
function translationPart(message, ctx, bubble) {
  const known = translations.get(translationKey(ctx, message));
  if (!known) return null;
  const again = () => translate(message, ctx);
  if (known.state === "working") return el("div", "message-actions-translation-line", "Translating...");
  if (known.state === "failed") {
    return el("div", "message-actions-translation-line", "Couldn't translate. ", linkButton("Retry", () => {
      translations.delete(translationKey(ctx, message));
      again();
    }));
  }
  if (known.original) {
    return el("div", "message-actions-translation-line", "Showing original · ", linkButton("See translation", again));
  }
  const body = bubble.querySelector(".body");
  if (body) body.hidden = true;
  return el(
    "div",
    "message-actions-translation",
    el("div", "body", renderSpans(known.spans)),
    el("div", "message-actions-translation-line", "Translated · ", linkButton("See original", again)),
  );
}

messageActions.push(
  { id: "react", order: 2, quick: true, label: "React", icon: "mood", visible: written, run: react },
  { id: "reply", order: 3, quick: true, label: "Reply", icon: "reply", visible: (message, ctx) => written(message) && boxHere(ctx), run: reply },
  { id: "forward", order: 20, label: "Forward", icon: "forward", visible: (message, ctx) => written(message) && inChat(ctx), run: forward },
  {
    id: "copy-link",
    order: 30,
    label: "Copy link",
    icon: "link",
    visible: (message, ctx) => written(message) && inChat(ctx) && ctx.chatId !== NOTES_CHAT,
    run: (message, ctx) => copy(messageLink(ctx.chatId, message.id), "Link copied"),
  },
  {
    id: "copy-text",
    order: 40,
    label: "Copy text",
    icon: "content_copy",
    visible: (message) => written(message) && Boolean(message.copy_text),
    run: (message) => copy(message.copy_text, "Text copied"),
  },
  {
    id: "save",
    order: 50,
    visible: (message, ctx) => written(message) && inChat(ctx),
    node: (message, ctx, close) =>
      toggleLine(message, ctx, close, {
        field: "saved",
        rest: "/saved",
        off: { label: "Save this message", icon: "bookmark" },
        on: { label: "Unsave this message", icon: "bookmark_remove" },
      }),
  },
  {
    id: "pin",
    order: 60,
    visible: (message, ctx) => written(message) && inChat(ctx),
    node: (message, ctx, close) =>
      toggleLine(message, ctx, close, {
        field: "pinned",
        rest: "/pin",
        off: { label: "Pin for everyone", icon: "keep" },
        on: { label: "Unpin", icon: "keep_off" },
      }),
  },
  { id: "edit", order: 70, label: "Edit", icon: "edit", visible: (message, ctx) => message.own && written(message) && boxHere(ctx), run: edit },
  {
    id: "unread",
    order: 80,
    label: "Mark as unread",
    icon: "chat_bubble",
    visible: (message, ctx) => !message.own && written(message) && inChat(ctx),
    run: markUnread,
  },
  {
    id: "translate",
    order: 90,
    label: (message) => {
      const known = translations.get(translationKey({ chatId: app.conversation.current() }, message));
      return known && known.state === "done" && !known.original ? "See original" : "Translate";
    },
    icon: "translate",
    visible: (message, ctx) => written(message) && inChat(ctx) && Boolean(message.copy_text),
    run: translate,
  },
  { id: "delete", order: 100, label: "Delete", icon: "delete", danger: true, visible: (message, ctx) => message.own && written(message) && inChat(ctx), run: remove },
);

messageParts.push(
  { id: "translation", place: "bottom", draw: translationPart },
  {
    // message_row.rs: a check once sent, two once seen; the label says by whom.
    id: "receipt",
    place: "meta",
    draw(message) {
      if (!message.own || !message.receipt) return null;
      const node = icon(message.receipt.read ? "done_all" : "done", 14);
      node.classList.add("message-actions-receipt");
      node.classList.toggle("read", Boolean(message.receipt.read));
      node.title = message.receipt.label;
      node.setAttribute("role", "img");
      node.setAttribute("aria-label", message.receipt.label);
      return node;
    },
  },
  {
    id: "undo-delete",
    place: "deleted",
    visible: (message, ctx) => message.own && inChat(ctx),
    draw: (message, ctx) => linkButton("Undo", () => restore(message, ctx)),
  },
);

// Who types where: chat id → user id → `{ name, until }`.
const typists = new Map();
const typingLines = new Set();
let typingTimer = null;

function typingText(chatId) {
  const now = Date.now();
  const people = typists.get(chatId);
  if (!people) return "";
  for (const [id, typist] of people) if (typist.until <= now) people.delete(id);
  const names = [...people.values()].map((typist) => typist.name || "Someone");
  if (names.length === 0) return "";
  return names.length === 1 ? `${names[0]} is typing...` : `${names.length} people are typing...`;
}

function drawTyping() {
  clearTimeout(typingTimer);
  for (const line of typingLines) {
    const text = line.chatId ? typingText(line.chatId) : "";
    line.label.textContent = text;
    line.element.hidden = text === "";
  }
  const ends = [...typists.values()].flatMap((people) => [...people.values()].map((typist) => typist.until));
  if (ends.length > 0) typingTimer = setTimeout(drawTyping, Math.max(Math.min(...ends) - Date.now(), 0) + 50);
}

function typing(chatId, id, name, active) {
  if (!typists.has(chatId)) typists.set(chatId, new Map());
  const people = typists.get(chatId);
  if (active) people.set(id, { name, until: Date.now() + TYPING_SHOWN_MS });
  else people.delete(id);
  drawTyping();
}

async function askTyping(chatId) {
  try {
    const answer = await api("GET", `/api/chats/${encode(chatId)}/typing`);
    for (const typist of answer.typing) typing(chatId, typist.id, typist.name, true);
  } catch (error) {
    app.failed(error);
  }
}

strips.push({
  id: "typing",
  place: "bottom",
  create() {
    const dots = el("span", "message-actions-dots", el("span"), el("span"), el("span"));
    const label = el("span", "message-actions-typing-text");
    const element = el("div", "message-actions-typing", dots, label);
    element.setAttribute("aria-live", "polite");
    element.hidden = true;
    const line = { element, label, chatId: null };
    typingLines.add(line);
    return {
      element,
      setChat(chat) {
        const id = chat ? chat.id : null;
        if (id !== line.chatId) {
          line.chatId = id;
          if (id) askTyping(id);
        }
        drawTyping();
      },
    };
  },
});

live.push({ id: "typing", type: "typing", handle: ({ data }) => typing(data.chat, data.id, data.name, data.active) });

// The user types: only real keys in a chat's box, and at most every 5 seconds.
const typedAt = new Map();
composerHooks.push({
  id: "typing",
  input(composer, event) {
    const chatId = composer.chatId;
    if (!event.isTrusted || !chatId || !app.chat(chatId) || !composer.input.value.trim()) return;
    const now = Date.now();
    if (now - (typedAt.get(chatId) || 0) < TYPING_EVERY_MS) return;
    typedAt.set(chatId, now);
    api("POST", `/api/chats/${encode(chatId)}/typing`).catch((error) => {
      if (error.status !== 503) app.failed(error);
    });
  },
});
