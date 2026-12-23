// The pinned banner under the header (views/pin_banner.rs): the chat's pinned messages, one at a
// time with "1 of 3" and arrows, a tap opens the message, × unpins it for everyone. Its element is
// made once; its children change only when what it shows does.
import { api } from "../../api.js";
import { el, icon } from "../../dom.js";
import { app } from "../../registry.js";
import { toast } from "../../ui.js";
import { chatPath, enc, guarded, iconButton, problemText } from "./shared.js";

// The pins of a chat, newest first as the server gives them. `null` when they cannot be had.
export const fetchPins = async (chatId) => (await api("GET", chatPath(chatId, "/pins"))).pins || [];

export function pinStrip(onChat) {
  const element = el("div", "chat-side-pins");
  element.hidden = true;
  let chatId = null;
  let pins = [];
  let index = 0;
  let asked = 0;
  let drawnKey = null;
  let busy = false;
  let unpin = null;

  async function load() {
    const mine = ++asked;
    const id = chatId;
    if (id === null) return;
    try {
      const found = await fetchPins(id);
      if (mine !== asked || id !== chatId) return;
      pins = found;
    } catch (error) {
      if (mine !== asked || id !== chatId) return;
      app.failed(error);
      // Signed out of Teams: nothing to show. Another failure keeps what was shown.
      if (error.code !== "teams not signed in") return;
      pins = [];
    }
    draw();
  }

  async function unpinShown() {
    const pin = pins[index];
    if (busy || !pin) return;
    busy = true;
    unpin.disabled = true;
    const id = chatId;
    try {
      await api("DELETE", `${chatPath(id, "/messages/")}${enc(pin.id)}/pin`);
    } catch (error) {
      app.failed(error);
      if (id === chatId) toast(problemText(error, "Could not unpin the message."));
    } finally {
      busy = false;
      if (unpin) unpin.disabled = false;
    }
    if (id === chatId) await load();
  }

  function draw() {
    if (index >= pins.length) index = 0;
    const key = JSON.stringify([chatId, index, pins.map((pin) => [pin.id, pin.author, pin.preview])]);
    if (key === drawnKey) return;
    drawnKey = key;
    element.hidden = pins.length === 0;
    if (pins.length === 0) return element.replaceChildren();
    const pin = pins[index];
    const open = el(
      "button",
      "chat-side-pin-open",
      icon("keep", 14),
      el("span", "chat-side-pin-label", "Pinned"),
      pin.author ? el("span", "chat-side-pin-author", pin.author) : null,
      el("span", "chat-side-pin-preview", pin.preview || "Pinned message"),
    );
    open.type = "button";
    open.addEventListener("click", guarded(() => app.conversation.reveal(pin.id)));
    const step = (by) => () => {
      index = (index + by + pins.length) % pins.length;
      draw();
    };
    unpin = iconButton("close", "Unpin for everyone", "chat-side-pin-unpin", unpinShown);
    unpin.disabled = busy;
    element.replaceChildren(
      el(
        "div",
        "chat-side-pin-banner",
        open,
        ...(pins.length > 1
          ? [
              el("span", "chat-side-pin-position", `${index + 1} of ${pins.length}`),
              iconButton("keyboard_arrow_up", "Previous pinned message", "chat-side-pin-step", step(-1)),
              iconButton("keyboard_arrow_down", "Next pinned message", "chat-side-pin-step", step(1)),
            ]
          : []),
        unpin,
      ),
    );
  }

  return {
    element,
    // After every list refresh: only another chat is fetched again.
    setChat: guarded((chat) => {
      const id = (app.conversation ? app.conversation.current() : chat?.id) ?? null;
      onChat(id);
      if (id === chatId) return;
      chatId = id;
      pins = [];
      index = 0;
      draw();
      load();
    }),
    // The pins of `chat` changed, or live updates (re)started: `null` for any chat.
    changed(chat) {
      if (chatId !== null && (chat === null || chat === chatId)) load();
    },
  };
}
