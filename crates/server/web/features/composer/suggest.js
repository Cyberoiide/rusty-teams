// A list over the box that the keyboard drives while the text box keeps focus: @mentions and slash
// commands (desktop composer/mentions.rs, slash.rs). Up and Down move, Enter and Tab pick, Escape
// closes. While it is open it keeps Enter, so Enter never sends the message.
import { el } from "../../dom.js";
import { guard } from "../../registry.js";

let made = 0;

export function createSuggest(className, label) {
  const node = el("div", `composer-suggest ${className}`);
  node.hidden = true;
  node.setAttribute("role", "listbox");
  node.setAttribute("aria-label", label);
  node.id = `composer-suggest-${++made}`;
  let items = [];
  let at = 0;
  let pick = null;

  // Scrolls the list only: scrollIntoView would also move the messages under it.
  function keepInView() {
    const on = node.querySelector(".composer-on");
    if (!on) return;
    if (on.offsetTop < node.scrollTop) node.scrollTop = on.offsetTop;
    else if (on.offsetTop + on.offsetHeight > node.scrollTop + node.clientHeight) {
      node.scrollTop = on.offsetTop + on.offsetHeight - node.clientHeight;
    }
  }

  function draw(header, empty) {
    node.replaceChildren();
    if (header) node.append(el("div", "composer-suggest-header", header));
    if (items.length === 0 && empty) node.append(el("div", "composer-suggest-empty", empty));
    items.forEach((item, index) => {
      const row = el(
        "button",
        index === at ? "composer-suggest-row composer-on" : "composer-suggest-row",
        el("span", "composer-suggest-label", item.label),
        item.detail ? el("span", "composer-suggest-detail", item.detail) : null,
      );
      row.type = "button";
      row.setAttribute("role", "option");
      row.setAttribute("aria-selected", String(index === at));
      // The box keeps focus, and with it the phone's keyboard.
      row.addEventListener("mousedown", (event) => event.preventDefault());
      row.addEventListener("click", () => choose(index));
      node.append(row);
    });
    keepInView();
  }

  function choose(index) {
    const item = items[index];
    const run = pick;
    close();
    if (item && run) guard(() => run(item));
  }

  function close() {
    node.hidden = true;
    items = [];
    pick = null;
  }

  return {
    node,
    get open() {
      return !node.hidden;
    },
    // `items`: `{ label, detail }` and what `onPick(item)` needs. `empty` shows when there are none.
    show({ header = null, items: shown, empty = null, onPick }) {
      const same = items.length === shown.length && items.every((item, index) => item.key === shown[index].key);
      items = shown;
      if (!same) at = 0;
      pick = onPick;
      node.hidden = false;
      draw(header, empty);
    },
    close,
    keydown(event) {
      if (node.hidden) return false;
      const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
      if (step && items.length > 0) {
        at = (at + step + items.length) % items.length;
        node.querySelectorAll(".composer-suggest-row").forEach((row, index) => {
          row.classList.toggle("composer-on", index === at);
          row.setAttribute("aria-selected", String(index === at));
        });
        keepInView();
      } else if (event.key === "Enter" || (event.key === "Tab" && items.length > 0)) {
        if (event.isComposing) return true;
        choose(at);
      } else if (event.key === "Escape") {
        close();
      } else {
        return false;
      }
      event.preventDefault();
      return true;
    },
  };
}
