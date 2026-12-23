// Search, also by Ctrl+K (views/switcher.rs): chats, people and messages of `/api/search`. It only
// opens what is picked, which marks nothing read by itself; a person without a chat gets the New
// chat dialog, where nothing is created before its button.
import { api } from "../../api.js";
import { chatAvatar, face } from "../../avatar.js";
import { chatHref, el, icon } from "../../dom.js";
import { app } from "../../registry.js";
import { listTime } from "../../time.js";
import { dialog } from "../../ui.js";
import { newChat, personLine, SLOW } from "./people.js";
import { enc, isGroup } from "./shared.js";

const SEARCH_DEBOUNCE_MS = 250;
const MAX_QUERY = 200;
const FACE = 28;

function chatLine(chat) {
  const detail = isGroup(chat) ? `Group chat, ${chat.member_count || 0} participants` : "Chat";
  return el(
    "button",
    "chat-list-person",
    chatAvatar(chat, FACE),
    el(
      "span",
      "chat-list-person-lines",
      el("span", "chat-list-person-name", chat.title || ""),
      el("span", "chat-list-person-detail", detail),
    ),
  );
}

function messageLine(found) {
  const sender = found.sender || "Unknown";
  const snippet = el("span", "chat-list-snippet");
  for (const part of found.snippet || []) snippet.append(part.hit ? el("b", "chat-list-hit", part.text) : part.text);
  return el(
    "button",
    "chat-list-person chat-list-message",
    face(null, sender, FACE),
    el(
      "span",
      "chat-list-person-lines",
      el(
        "span",
        "chat-list-message-head",
        el("span", "chat-list-person-name", sender),
        el("span", "chat-list-person-detail", `in ${found.chat_title || ""}`),
        el("span", "chat-list-time", listTime(found.at)),
      ),
      snippet,
    ),
  );
}

export function openSearch() {
  const input = el("input", "chat-list-search-input");
  input.type = "text";
  input.placeholder = "Jump to a chat, channel, person or message";
  input.setAttribute("aria-label", "Search");
  const list = el("div", "chat-list-people chat-list-search-list");
  const note = el("div", "chat-list-note");
  note.setAttribute("role", "status");
  const hints = el(
    "div",
    "chat-list-hints",
    el("span", null, "Enter to open"),
    el("span", null, "Arrows to select"),
    el("span", null, "Esc to close"),
  );
  let picks = [];
  let at = 0;
  let asked = 0;
  let timer = null;

  const { close } = dialog({
    title: "Search",
    body: el("div", "chat-list-search", el("label", "chat-list-search-box", icon("search", 14), input), note, list, hints),
  });

  const go = (href) => {
    close();
    location.hash = href;
  };

  function person(found) {
    const chat = app.chats().find((row) => row.partner === found.id);
    if (chat) return go(chatHref(chat.id));
    close();
    newChat([found]);
  }

  function highlight(next) {
    if (picks.length === 0) return;
    picks[at].node.classList.remove("chat-list-active");
    at = (next + picks.length) % picks.length;
    picks[at].node.classList.add("chat-list-active");
    picks[at].node.scrollIntoView({ block: "nearest" });
  }

  function draw({ chats = [], people = [], messages = [] }) {
    const groups = [
      ["Chats", chats.map((chat) => [chatLine(chat), () => go(chatHref(chat.id))])],
      ["People", people.map((found) => [personLine("button", found, FACE), () => person(found)])],
      ["Messages", messages.map((found) => [messageLine(found), () => go(chatHref(found.chat_id, found.message_id))])],
    ];
    picks = [];
    const nodes = [];
    for (const [title, rows] of groups) {
      if (rows.length === 0) continue;
      nodes.push(el("div", "chat-list-group", title));
      for (const [node, open] of rows) {
        node.type = "button";
        node.addEventListener("click", open);
        nodes.push(node);
        picks.push({ node, open });
      }
    }
    list.replaceChildren(...nodes);
    at = 0;
    highlight(0);
  }

  input.addEventListener("input", () => {
    clearTimeout(timer);
    const typed = input.value.trim().slice(0, MAX_QUERY);
    const mine = ++asked;
    // What the text before found is not what Enter should open now.
    draw({});
    note.textContent = "";
    if (!typed) return;
    timer = setTimeout(async () => {
      try {
        const found = await api("GET", `/api/search?q=${enc(typed)}`);
        if (mine !== asked) return;
        draw(found);
        if (found.partial) note.textContent = SLOW;
      } catch (error) {
        app.failed(error);
        if (mine === asked) note.textContent = "Search failed";
      }
    }, SEARCH_DEBOUNCE_MS);
  });
  input.addEventListener("keydown", (event) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (step) {
      event.preventDefault();
      highlight(at + step);
    } else if (event.key === "Enter" && picks.length > 0 && !event.isComposing) {
      event.preventDefault();
      picks[at].open();
    }
  });
  input.focus();
}
