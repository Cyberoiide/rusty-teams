// What the parts of the composer feature share: which box is theirs, and edits of its text that
// save the draft as typing does.
import { el, icon } from "../../dom.js";

export const PHONE = window.matchMedia("(max-width: 699px)");
export const TOUCH = window.matchMedia("(pointer: coarse)");

// The feature serves the chat box. A channel's box has a `kind` of its own.
export const inChat = (composer) => composer.kind === "chat";

export const chatPath = (composer, rest) => `/api/chats/${encodeURIComponent(composer.chatId)}${rest}`;

// Replaces `start..end` of the box with `text`, then selects `select` (offsets in the new text,
// from `start`), or puts the caret after it. The draft saves and the hooks hear it.
export function edit(composer, start, end, text, select) {
  const { input } = composer;
  input.focus();
  input.setRangeText(text, start, end, "end");
  if (select) input.setSelectionRange(start + select[0], start + select[1]);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

// The whole box becomes `text`, as typing it would.
export function replaceAll(composer, text) {
  edit(composer, 0, composer.input.value.length, text);
}

// The node of one of the box's buttons (composer.js marks them by id).
export const buttonOf = (composer, id) => composer.element.querySelector(`.composer-button[data-button="${id}"]`);

// `label` is a text, a node, or a list of them.
export function textButton(className, label, run) {
  const button = el("button", className, ...[label].flat());
  button.type = "button";
  button.addEventListener("click", run);
  return button;
}

export function iconButton(className, name, label, run, size = 16) {
  const button = el("button", className, icon(name, size));
  button.type = "button";
  button.title = label;
  button.setAttribute("aria-label", label);
  button.addEventListener("click", run);
  return button;
}

// "Up to %{max} attachments per message." and the like: `%{name}` in `text` from `values`.
export const fill = (text, values) => text.replace(/%\{(\w+)\}/g, (_, name) => String(values[name] ?? ""));
