// Copilot about the open chat (conversation/copilot.rs): the greeting, three suggestions and a box.
// A question goes only on a tap of a suggestion or Send, or Enter in the box. The turns stay in
// memory for the chat that is open, and go when another chat opens. Without Copilot on the account
// the panel closes and its button goes until the page loads again.
import { api } from "../../api.js";
import { el, icon } from "../../dom.js";
import { app } from "../../registry.js";
import { toast } from "../../ui.js";
import { closePanel, openKind, openPanel } from "./panel.js";
import { UNCLEAR, chatPath, guarded } from "./shared.js";

// On a touch screen Return makes a new line and only Send sends, as in composer.js.
const TOUCH = window.matchMedia("(pointer: coarse)");

export const KIND = "copilot";
const NAME = "Copilot";
const SUGGESTIONS = ["What decisions were made?", "What are open items?", "Summarize this chat"];
const REASONS = { prompt: "The question is empty or too long.", "teams not signed in": "Teams is signed out." };

let off = false;
// The turns of one chat: `{ prompt, answer, problem }`, `answer` and `problem` null while asked.
// `busy` while a question waits for its answer.
let turns = { chatId: null, list: [], busy: false, draw: () => {} };

export const copilotOff = () => off;

// Another chat (or none) is open: its turns go.
export function copilotChat(chatId) {
  if (turns.chatId !== chatId) turns = { chatId, list: [], busy: false, draw: () => {} };
}

export function openCopilot(chat, mark) {
  copilotChat(chat.id);
  const mine = turns;
  const log = el("div", "chat-side-copilot-log");
  log.setAttribute("aria-live", "polite");
  const input = el("textarea", "chat-side-copilot-input");
  input.rows = 2;
  input.placeholder = `Message ${NAME}`;
  input.setAttribute("aria-label", `Message ${NAME}`);
  const send = el("button", "chat-side-copilot-send", icon("send", 18));
  send.type = "button";
  send.title = "Send";
  send.setAttribute("aria-label", "Send");

  function draw() {
    const nodes = [];
    if (mine.list.length === 0) {
      nodes.push(el("p", "chat-side-copilot-greeting", "Hi, how can I help?"));
      for (const text of SUGGESTIONS) {
        const chip = el("button", "chat-side-copilot-suggestion", text);
        chip.type = "button";
        chip.disabled = mine.busy;
        chip.addEventListener("click", guarded(() => ask(text)));
        nodes.push(chip);
      }
    }
    for (const turn of mine.list) {
      nodes.push(el("div", "chat-side-copilot-prompt", turn.prompt));
      if (turn.problem) {
        nodes.push(el("div", "chat-side-copilot-problem", `${NAME} could not answer:`, el("br"), turn.problem));
      } else if (turn.answer === null) {
        nodes.push(el("div", "chat-side-copilot-reading", `${NAME} is reading the chat ...`));
      } else {
        nodes.push(el("div", "chat-side-copilot-answer", turn.answer));
      }
    }
    log.replaceChildren(...nodes);
    log.scrollTop = log.scrollHeight;
    send.disabled = mine.busy;
  }

  // A late answer draws in whichever panel shows these turns then.
  mine.draw = () => log.isConnected && draw();

  async function ask(text, fromBox = false) {
    const prompt = text.trim();
    if (mine.busy || !prompt) return;
    mine.busy = true;
    const turn = { prompt, answer: null, problem: null };
    mine.list.push(turn);
    if (fromBox) input.value = "";
    draw();
    try {
      const { text: answer } = await api("POST", chatPath(mine.chatId, "/copilot"), { prompt });
      turn.answer = typeof answer === "string" ? answer : "";
    } catch (error) {
      app.failed(error);
      if (error.code === "copilot off") {
        mine.list.splice(mine.list.indexOf(turn), 1);
        mine.busy = false;
        return turnOff();
      }
      turn.problem = error.code ? REASONS[error.code] || "Teams did not answer." : UNCLEAR;
    } finally {
      mine.busy = false;
    }
    mine.draw();
  }

  send.addEventListener("click", guarded(() => ask(input.value, true)));
  input.addEventListener(
    "keydown",
    guarded((event) => {
      if (event.key !== "Enter" || event.shiftKey || event.isComposing || event.keyCode === 229 || TOUCH.matches) return;
      event.preventDefault();
      ask(input.value, true);
    }),
  );
  const logo = el("img", "chat-side-copilot-logo");
  logo.src = "/symbols/copilot_color.svg";
  logo.alt = "";
  openPanel({
    kind: KIND,
    chatId: chat.id,
    title: [logo, NAME],
    label: NAME,
    closeLabel: `Close ${NAME}`,
    className: "chat-side-copilot",
    body: el("div", "chat-side-copilot-body", log, el("div", "chat-side-copilot-box", input, send)),
    onClose: mark,
  });
  draw();
}

function turnOff() {
  off = true;
  if (openKind() === KIND) closePanel();
  app.conversation.redraw();
  toast(`${NAME} is not available for this account.`);
}
