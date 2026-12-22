// The emoji picker, for reactions and for the message box. Stands in until the feature is there:
// the quick reactions of Teams (app-state/src/emoji/recent.rs).
import { el } from "../../dom.js";
import { popup } from "../../ui.js";

const QUICK = ["👍", "❤️", "😆", "😮", "😢", "😡"];

// `{ glyph }`, or `{ custom: name }` for one of the user's own pack, or `null` when it is closed.
export function pickEmoji(anchor) {
  return new Promise((resolve) => {
    let picked = null;
    const buttons = QUICK.map((glyph) => {
      const button = el("button", "emoji-choice", glyph);
      button.type = "button";
      button.addEventListener("click", () => {
        picked = { glyph };
        close();
      });
      return button;
    });
    const close = popup(anchor, el("div", "emoji-picker", ...buttons), () => resolve(picked));
  });
}
