// The people of a group chat (views/chat_members.rs): who is in it, Add people, Remove from chat.
// New members get no chat history unless the user picks some.
import { api } from "../../api.js";
import { el, icon } from "../../dom.js";
import { app } from "../../registry.js";
import { confirm, dialog } from "../../ui.js";
import { personLine, peopleField } from "./people.js";
import { chatPath, enc, postOnce, write } from "./shared.js";

const FACE = 32;
const MAX_DAYS = 365;

export function openMembers(chat) {
  const count = el("div", "chat-list-count");
  const list = el("div", "chat-list-people chat-list-members");
  let members = [];

  async function load() {
    try {
      ({ members } = await api("GET", `${chatPath(chat)}/members`));
    } catch (error) {
      app.failed(error);
      return;
    }
    count.textContent = `People (${members.length})`;
    list.replaceChildren(...members.map(memberLine));
  }

  function memberLine(member) {
    if (member.me) return personLine("div", member, FACE, el("span", "chat-list-you", "You"));
    if (!member.id) return personLine("div", member, FACE);
    const remove = el("button", "chat-list-icon-button", icon("close", 16));
    remove.type = "button";
    remove.title = "Remove from chat";
    remove.setAttribute("aria-label", "Remove from chat");
    remove.addEventListener("click", async () => {
      const yes = await confirm({
        title: `Remove ${member.name} from the conversation?`,
        text: "They'll still have access to the chat history.",
        action: "Remove",
        danger: true,
      });
      if (yes && (await write("Remove from chat", "DELETE", `${chatPath(chat)}/members/${enc(member.id)}`))) load();
    });
    return personLine("div", member, FACE, remove);
  }

  dialog({
    title: chat.title || "View and add participants",
    body: el("div", "chat-list-form", count, list),
    actions: [
      {
        label: "Add people",
        primary: true,
        run() {
          addPeople(chat, new Set(members.map((member) => member.id)), load);
          return false;
        },
      },
    ],
  });
  load();
}

function historyChoice(value, label, checked, ...more) {
  const radio = el("input");
  radio.type = "radio";
  radio.name = "chat-list-history";
  radio.value = value;
  radio.checked = checked;
  return el("label", "chat-list-choice", radio, el("span", null, label), ...more);
}

function addPeople(chat, members, added) {
  let buttons = [];
  const sender = postOnce(
    "They may have been added. If they are not there, close this and start again.",
    "They may have been added. Check the people of the chat before you add them again.",
  );
  const field = peopleField(() => (buttons[0].disabled = sender.busy || field.picked().length === 0), members);
  const days = el("input", "chat-list-days");
  days.type = "number";
  days.min = "1";
  days.max = String(MAX_DAYS);
  days.value = "1";
  days.setAttribute("aria-label", "Days");
  const choices = el(
    "div",
    "chat-list-choices",
    historyChoice("none", "Don't include chat history", true),
    historyChoice("days", "Include history from the past number of days:", false, days),
    historyChoice("all", "Include all chat history", false),
  );
  // Not on focus, which Tab gives too: sharing history is a choice.
  days.addEventListener("input", () => (choices.querySelector('[value="days"]').checked = true));

  function history() {
    const picked = choices.querySelector("input:checked").value;
    if (picked !== "days") return picked;
    return Math.min(MAX_DAYS, Math.max(1, Math.round(Number(days.value) || 1)));
  }

  ({ buttons } = dialog({
    title: "Add people",
    body: el("div", "chat-list-form", field.element, choices, sender.note),
    actions: [
      {
        label: "Add",
        primary: true,
        disabled: true,
        async run() {
          const people = field.picked().map(({ id, name }) => ({ id, name }));
          // Taken away while the last try was under way.
          if (people.length === 0) return false;
          const done = await sender.post(`${chatPath(chat)}/members`, { people, history: history() });
          added();
          app.refreshList();
          return done !== null;
        },
      },
    ],
  }));
  field.input.focus();
}
