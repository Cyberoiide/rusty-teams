// Picking people (views/new_chat.rs): "To:" with a people search and the picked ones as chips, and
// the New chat dialog. Nothing is created before the button that names it is pressed.
import { api } from "../../api.js";
import { face } from "../../avatar.js";
import { chatHref, el, icon } from "../../dom.js";
import { app } from "../../registry.js";
import { dialog } from "../../ui.js";
import { enc, postOnce, textInput } from "./shared.js";

const SEARCH_DEBOUNCE_MS = 250;
const MAX_QUERY = 100;
// `partial`: the server did not wait longer, but keeps what the directory answers.
export const SLOW = "The directory is slow. Type again to search it.";
const CHIP_FACE = 20;
const ROW_FACE = 32;

// A person as a line of a list: face, name, and mail or job title under it.
export function personLine(tag, person, size, ...trail) {
  return el(
    tag,
    "chat-list-person",
    face(person.id, person.name, size),
    el(
      "span",
      "chat-list-person-lines",
      el("span", "chat-list-person-name", person.name || ""),
      person.mail || person.title ? el("span", "chat-list-person-detail", person.mail || person.title) : null,
    ),
    ...trail,
  );
}

// `changed()` runs when the picked people change. `skip` are ids not to offer, such as members.
export function peopleField(changed, skip = new Set()) {
  const picked = new Map();
  let asked = 0;
  let timer = null;
  const input = el("input", "chat-list-to-input");
  input.type = "text";
  input.placeholder = "Enter name or email";
  input.setAttribute("aria-label", "To:");
  const chips = el("span", "chat-list-chips");
  const note = el("div", "chat-list-note");
  const results = el("div", "chat-list-people chat-list-results");

  function add(person) {
    picked.set(person.id, person);
    drawChips();
    changed();
  }

  function drawChips() {
    chips.replaceChildren(
      ...[...picked.values()].map((person) => {
        const remove = el("button", "chat-list-chip-remove", icon("close", 14));
        remove.type = "button";
        remove.setAttribute("aria-label", `Remove ${person.name}`);
        remove.addEventListener("click", () => {
          picked.delete(person.id);
          drawChips();
          changed();
          input.focus();
        });
        return el("span", "chat-list-chip", face(person.id, person.name, CHIP_FACE), el("span", null, person.name), remove);
      }),
    );
  }

  function drawResults(people) {
    results.replaceChildren(
      ...people
        .filter((person) => !picked.has(person.id) && !skip.has(person.id))
        .map((person) => {
          const line = personLine("button", person, ROW_FACE);
          line.type = "button";
          line.addEventListener("click", () => {
            add(person);
            // An answer still on its way is for the text that goes.
            clearTimeout(timer);
            asked += 1;
            note.textContent = "";
            input.value = "";
            results.replaceChildren();
            input.focus();
          });
          return line;
        }),
    );
  }

  input.addEventListener("input", () => {
    clearTimeout(timer);
    const typed = input.value.trim().slice(0, MAX_QUERY);
    const mine = ++asked;
    note.textContent = "";
    if (!typed) return drawResults([]);
    timer = setTimeout(async () => {
      note.textContent = "Searching ...";
      try {
        const { people, partial } = await api("GET", `/api/people?q=${enc(typed)}`);
        if (mine !== asked) return;
        drawResults(people);
        if (partial) note.textContent = SLOW;
        else note.textContent = results.childElementCount === 0 ? `No people found for "${typed}"` : "";
      } catch (error) {
        if (mine !== asked) return;
        note.textContent = "Search failed";
        app.failed(error);
      }
    }, SEARCH_DEBOUNCE_MS);
  });
  input.addEventListener("keydown", (event) => {
    if (event.key !== "Backspace" || input.value || picked.size === 0) return;
    picked.delete([...picked.keys()].at(-1));
    drawChips();
    changed();
  });

  const element = el(
    "div",
    "chat-list-field",
    el("label", "chat-list-to", el("span", "chat-list-to-label", "To:"), chips, input),
    note,
    results,
  );
  return { element, input, add, picked: () => [...picked.values()] };
}

// The New chat dialog, with `people` picked already (a person found in search).
export function newChat(people = []) {
  const name = textInput("Group name (optional)");
  let buttons = [];
  const field = peopleField(update);
  const sender = postOnce(
    "The chat may have been created. If it is not there, close this and start again.",
    "The chat may have been created. Check the chat list before you start it again.",
  );

  function update() {
    const count = field.picked().length;
    name.hidden = count < 2;
    if (buttons[0]) {
      buttons[0].textContent = count > 1 ? "Create group chat" : "Start chat";
      buttons[0].disabled = sender.busy || count === 0;
    }
  }

  async function create() {
    const picked = field.picked();
    // Taken away while the last try was under way.
    if (picked.length === 0) return false;
    const topic = picked.length > 1 ? name.value.trim() : "";
    const body = { people: picked.map((person) => person.id) };
    if (topic) body.topic = topic;
    const made = await sender.post("/api/chats", body);
    if (!made) return false;
    if (sender.note.closest("dialog[open]")) location.hash = chatHref(made.id);
    else app.refreshList();
  }

  // Under "To:", above what the search found.
  field.element.firstChild.after(name);
  ({ buttons } = dialog({
    title: "New chat",
    body: el("div", null, field.element, sender.note),
    actions: [{ label: "Start chat", primary: true, disabled: true, run: create }],
  }));
  for (const person of people) field.add(person);
  update();
  field.input.focus();
}
