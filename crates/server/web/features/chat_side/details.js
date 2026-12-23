// Chat details (conversation/channel_details.rs): "In this chat", the people, the pinned messages,
// the newest shared files, and Mute. A tap on a person opens their card.
import { api } from "../../api.js";
import { face } from "../../avatar.js";
import { el, icon } from "../../dom.js";
import { app, chatMenu } from "../../registry.js";
import { openMembers } from "../chat_list/members.js";
import { fileCard } from "../message_content/message_content.js";
import { closePanel, openKind, openPanel, panelChat } from "./panel.js";
import { fetchPins } from "./pins.js";
import { openProfile } from "./profile.js";
import { PHONE, chatPath, guarded, loadInto, textButton } from "./shared.js";

export const KIND = "details";
const ITEM_FACE = 24;
const PEOPLE_SHOWN = 7;
const PINS_SHOWN = 3;
const FILES_SHOWN = 3;

// The drawn panel's parts that change while it is open.
let parts = null;

const muteEntry = () => chatMenu.find((entry) => entry.id === "chat-list-mute") || null;
const isGroup = (chat) => (chat.kind || "").toLowerCase() === "group";

function section(title, ...children) {
  return el("section", "chat-side-section", el("h3", "chat-side-section-title", title), ...children);
}

function seeAll(tooltip, run) {
  const node = textButton("chat-side-see-all", "See all", run);
  node.title = tooltip;
  return node;
}

// On a phone the panel covers the chat: it goes before the chat shows something.
const leaveOnPhone = () => PHONE.matches && closePanel();

function people(chat, { members = [], group }) {
  const rows = members.slice(0, PEOPLE_SHOWN).map((member) => {
    const name = member.me ? "You" : member.name || "Unknown person";
    const line = [face(member.id || null, member.name, ITEM_FACE), el("span", "chat-side-person-name", name)];
    if (member.me || !member.id) return el("div", "chat-side-person", ...line);
    const node = el("button", "chat-side-person", ...line);
    node.type = "button";
    node.addEventListener("click", guarded(() => openProfile(node, member)));
    return node;
  });
  const all = group || isGroup(chat) ? seeAll("See everyone in this chat", () => openMembers(chat)) : null;
  return section(`People (${members.length})`, ...rows, all);
}

function pinned(pins) {
  if (pins.length === 0) return null;
  const list = el("div", "chat-side-pin-list");
  const draw = (count) =>
    list.replaceChildren(
      ...pins.slice(0, count).map((pin) => {
        const node = el(
          "button",
          "chat-side-pin-row",
          pin.author ? el("span", "chat-side-pin-author", pin.author) : null,
          el("span", "chat-side-pin-preview", pin.preview || "Pinned message"),
        );
        node.type = "button";
        node.addEventListener(
          "click",
          guarded(() => {
            leaveOnPhone();
            app.conversation.reveal(pin.id);
          }),
        );
        return node;
      }),
    );
  draw(PINS_SHOWN);
  const more =
    pins.length > PINS_SHOWN
      ? seeAll("See all pinned posts", () => {
          draw(pins.length);
          more.remove();
        })
      : null;
  return section("Pinned", list, more);
}

function sharedFiles(data) {
  const files = (data.files || []).slice(0, FILES_SHOWN);
  if (files.length === 0) return null;
  const all = seeAll("See all shared files", () => {
    // The tab first: closing the phone panel reads the chat only when it shows.
    app.conversation.showTab("chat-side-shared");
    leaveOnPhone();
  });
  return section("Shared", ...files.map((file) => el("div", "chat-side-item", fileCard(file))), all);
}

function muteButton(chat) {
  const entry = muteEntry();
  if (!entry) return null;
  const row = () => app.chat(chat.id) || chat;
  const node = el("button", "chat-side-mute");
  node.type = "button";
  const label = () => {
    const glyph = typeof entry.icon === "function" ? entry.icon(row()) : entry.icon;
    node.replaceChildren(icon(glyph || "notifications_off", 18), el("span", null, typeof entry.label === "function" ? entry.label(row()) : entry.label));
  };
  label();
  node.addEventListener(
    "click",
    guarded(async () => {
      if (node.disabled) return;
      node.disabled = true;
      try {
        // The chat list's own Mute; the new label comes with the next list (`listed`).
        await entry.run(row(), node);
      } finally {
        node.disabled = false;
      }
    }),
  );
  return { node, label };
}

export function openDetails(chat, mark) {
  let alive = true;
  const peoplePart = el("div");
  const pinsPart = el("div");
  const sharedPart = el("div");
  const mute = muteButton(chat);
  const loadPins = () =>
    loadInto(pinsPart, {
      async load() {
        try {
          return await fetchPins(chat.id);
        } catch (error) {
          if (error.code !== "teams not signed in") throw error;
          // Signed out of Teams there are no pins to show.
          app.failed(error);
          return [];
        }
      },
      draw: pinned,
      failed: "Could not load the pinned messages.",
      alive: () => alive,
    });
  loadInto(peoplePart, {
    load: () => api("GET", chatPath(chat.id, "/members")),
    draw: (data) => people(chat, data || {}),
    failed: "Could not load the people.",
    alive: () => alive,
  });
  loadPins();
  loadInto(sharedPart, {
    load: () => api("GET", chatPath(chat.id, "/shared?kind=files&limit=3")),
    draw: (data) => sharedFiles(data || {}),
    failed: "Could not load the shared files.",
    alive: () => alive,
  });
  openPanel({
    kind: KIND,
    chatId: chat.id,
    title: ["In this chat"],
    label: "Chat details",
    closeLabel: "Close chat details",
    className: "chat-side-details",
    body: el("div", "chat-side-details-body", peoplePart, pinsPart, sharedPart, mute ? mute.node : null),
    onClose() {
      alive = false;
      parts = null;
      mark();
    },
  });
  parts = { chatId: chat.id, loadPins, mute };
}

// After a new chat list: the label of Mute may have changed.
export function detailsListed() {
  if (parts && parts.mute && openKind() === KIND && panelChat() === parts.chatId) parts.mute.label();
}

export function detailsPinsChanged(chatId) {
  if (parts && (chatId === null || chatId === parts.chatId)) parts.loadPins();
}
