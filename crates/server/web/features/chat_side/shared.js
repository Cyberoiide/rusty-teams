// What the parts of the chat side share: paths, buttons, and loads that say when they fail.
import { el, icon } from "../../dom.js";
import { app, guard } from "../../registry.js";

export const enc = encodeURIComponent;
export const chatPath = (id, rest = "") => `/api/chats/${enc(id)}${rest}`;
export const PHONE = window.matchMedia("(max-width: 699px)");

// A registry callback or listener that cannot break the area it is drawn in.
export const guarded =
  (run, fallback = null) =>
  (...args) =>
    guard(() => run(...args), fallback);

// Only an answer with our server's `code` says what happened; a proxy's page or a lost line does not.
export const UNCLEAR = "No answer from the server. Try again.";
export const problemText = (error, failed) => (error && typeof error.code === "string" ? failed : UNCLEAR);

export function textButton(className, label, run) {
  const node = el("button", `chat-side-text-button ${className || ""}`.trim(), label);
  node.type = "button";
  node.addEventListener("click", guarded(run));
  return node;
}

export function iconButton(glyph, label, className, run) {
  const node = el("button", `chat-side-icon-button ${className}`, icon(glyph, 18));
  node.type = "button";
  node.title = label;
  node.setAttribute("aria-label", label);
  if (run) node.addEventListener("click", guarded(run));
  return node;
}

export const note = (text) => el("p", "chat-side-note", text);

// Fills `node` with `draw(answer)` of `load()`: `loading` first, and when it fails what `failed`
// says (a text, or a function of the error) with Try again. `alive()` false drops a late answer.
// Gives a function that loads again.
export function loadInto(node, { load, draw, failed, loading = "Loading ...", alive = () => true }) {
  let asked = 0;
  async function run() {
    const mine = ++asked;
    node.replaceChildren(note(loading));
    let answer;
    try {
      answer = await load();
    } catch (error) {
      if (mine !== asked || !alive()) return;
      app.failed(error);
      const said = problemText(error, typeof failed === "function" ? failed(error) : failed);
      node.replaceChildren(el("p", "chat-side-problem", said, " ", textButton("", "Try again", run)));
      return;
    }
    if (mine !== asked || !alive()) return;
    const drawn = guard(() => draw(answer), note("This could not be shown."));
    node.replaceChildren(...[drawn].flat().filter(Boolean));
  }
  run();
  return run;
}
