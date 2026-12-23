// The side panel beside the open chat (conversation/channel_details.rs, copilot.rs): one at a
// time, an island right of the conversation, full screen on a phone with a back arrow.
import { el } from "../../dom.js";
import { app, guard } from "../../registry.js";
import { PHONE, iconButton } from "./shared.js";

// { kind, chatId, element, onClose, kept }: `kept` is what keepUnread was before a phone panel.
let open = null;

export const openKind = () => (open ? open.kind : null);
export const panelChat = () => (open ? open.chatId : null);

export function closePanel() {
  if (!open) return;
  const was = open;
  open = null;
  was.element.remove();
  // Only for its own chat: another one opened meanwhile has its own state.
  if (was.kept !== null && app.conversation.current() === was.chatId) app.conversation.keepUnread(was.kept, false);
  if (was.onClose) guard(was.onClose);
}

// `title`: nodes or text of the header. `onClose` runs once it is gone, however it closed.
export function openPanel({ kind, chatId, title, label, closeLabel, body, className, onClose }) {
  // A panel in place of another of the same chat takes its state on, still unread.
  let kept = null;
  if (open && open.chatId === chatId) [kept, open.kept] = [open.kept, null];
  closePanel();
  const element = el(
    "aside",
    `island chat-side-panel ${className}`,
    el(
      "header",
      "chat-side-panel-header",
      iconButton("arrow_back", "Back", "chat-side-panel-back", closePanel),
      el("h2", "chat-side-panel-title", ...title),
      iconButton("close", closeLabel, "chat-side-panel-close", closePanel),
    ),
    el("div", "chat-side-panel-body", body),
  );
  element.setAttribute("aria-label", label);
  app.islands.append(element);
  // On a phone the panel covers the chat: what arrives meanwhile is not seen, so not read.
  if (kept === null && PHONE.matches) kept = app.conversation.keepUnread(true, false);
  open = { kind, chatId, element, onClose, kept };
  return element;
}

// A header action that opens and closes a panel of `kind`: `open(chat)` opens it.
export function panelAction({ id, kind, order, glyph, openLabel, closeLabel, visible, open: show }) {
  let button = null;
  const mark = () => {
    if (!button) return;
    const on = openKind() === kind;
    button.title = on ? closeLabel : openLabel;
    button.setAttribute("aria-label", button.title);
    button.setAttribute("aria-pressed", String(on));
  };
  return {
    id,
    order,
    icon: glyph,
    // Read when the header draws its buttons.
    get label() {
      return openKind() === kind ? closeLabel : openLabel;
    },
    visible: visible && ((chat) => guard(() => visible(chat), false)),
    run: (chat, node) =>
      guard(() => {
        button = node;
        if (openKind() === kind && panelChat() === chat?.id) closePanel();
        else if (chat) show(chat, mark);
        mark();
      }),
  };
}
