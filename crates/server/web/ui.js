// What features show over the page: menus, dialogs, toasts and the chat picker. Menus and popups
// open beside their anchor, and as a sheet at the bottom of a phone (app.css). They hang on the
// page, not on the anchor, so they stay open when the list under them is drawn again.
import { chatAvatar } from "./avatar.js";
import { el, icon, keyedChildren } from "./dom.js";
import { app } from "./registry.js";

const PHONE = window.matchMedia("(max-width: 699px)");
const EDGE = 8;
const ANCHOR_GAP = 4;
const LONG_PRESS_MS = 500;
const LONG_PRESS_SLOP = 10;
const LIFT_CLICK_MS = 400;
const LIFT_EVENTS = ["pointerup", "pointercancel"];
const TOAST_MS = 5000;
const SEARCH_DEBOUNCE_MS = 250;
const PICKER_AVATAR_SIZE = 32;
// A confirm's own button does nothing this soon after it opens.
const CONFIRM_DELAY_MS = 400;

// A click outside closes it, but not the end of a drag that started inside.
function modal(className, content, onClose) {
  const node = el("dialog", className, content);
  let outside = false;
  node.addEventListener("pointerdown", (event) => (outside = event.target === node));
  node.addEventListener("click", (event) => {
    if (outside && event.target === node) node.close();
  });
  node.addEventListener("close", () => {
    node.remove();
    if (onClose) onClose();
  });
  document.body.append(node);
  node.showModal();
  return node;
}

// Another page of the app opens: what was over this one goes.
export function closeOverlays() {
  for (const node of document.querySelectorAll("dialog[open]")) node.close();
}

// `content`, a node, beside `anchor`: an element, or a point `{ x, y }`. Returns `close`.
export function popup(anchor, content, onClose) {
  // Before it opens: the page below then loses its hover, and with it a button shown only on hover.
  const at =
    anchor instanceof Element ? anchor.getBoundingClientRect() : { left: anchor.x, top: anchor.y, bottom: anchor.y };
  const node = modal("popup", content, onClose);
  if (!PHONE.matches) {
    const { width, height } = node.getBoundingClientRect();
    const left = Math.min(at.left, window.innerWidth - width - EDGE);
    const below = at.bottom + ANCHOR_GAP;
    const top = below + height + EDGE <= window.innerHeight ? below : at.top - ANCHOR_GAP - height;
    node.style.left = `${Math.max(left, EDGE)}px`;
    node.style.top = `${Math.max(top, EDGE)}px`;
  }
  return () => node.close();
}

// Shows `content()` over `anchor` while the mouse is on it or the keyboard is at it; touch has
// none. It takes no click. In the top layer, so that nothing clips it, and inside `anchor`, so
// that it goes when the anchor is drawn again.
export function hint(anchor, content) {
  let node = null;
  const hide = () => {
    node?.remove();
    node = null;
    window.removeEventListener("scroll", hide, true);
  };
  const show = () => {
    if (node) return;
    node = el("span", "hint", content());
    node.popover = "manual";
    // The anchor's label says the same.
    node.setAttribute("aria-hidden", "true");
    anchor.append(node);
    node.showPopover();
    const at = anchor.getBoundingClientRect();
    const { width, height } = node.getBoundingClientRect();
    const left = Math.min(at.left + (at.width - width) / 2, document.documentElement.clientWidth - width - EDGE);
    const above = at.top - ANCHOR_GAP - height;
    node.style.left = `${Math.max(left, EDGE)}px`;
    const top = above >= EDGE ? above : at.bottom + ANCHOR_GAP;
    // A short window may have no room either way: it then lies over the anchor, which keeps the click.
    node.style.top = `${Math.max(EDGE, Math.min(top, window.innerHeight - height - EDGE))}px`;
    window.addEventListener("scroll", hide, true);
  };
  anchor.addEventListener("pointerenter", (event) => event.pointerType !== "touch" && show());
  anchor.addEventListener("pointerleave", hide);
  // A frame later: focus scrolls the anchor into view, and that scroll would close it at once.
  anchor.addEventListener("focus", () => requestAnimationFrame(() => anchor.matches(":focus-visible") && show()));
  anchor.addEventListener("blur", hide);
  anchor.addEventListener("keydown", (event) => event.key === "Escape" && hide());
}

// `items`: `{ label, icon, run, danger, checked, disabled }`, `{ node }` for a line of its own (a
// node, or a function of `close` that gives one), or `null` for a line between two groups.
export function menu(anchor, items) {
  const list = el("div", "menu");
  list.setAttribute("role", "menu");
  let shut;
  const close = () => shut();
  for (const item of items) {
    if (!item) {
      list.append(el("div", "menu-divider"));
      continue;
    }
    if (item.node) {
      list.append(typeof item.node === "function" ? item.node(close) : item.node);
      continue;
    }
    const line = el(
      "button",
      item.danger ? "menu-item danger" : "menu-item",
      item.icon ? icon(item.icon, 16) : null,
      el("span", "menu-label", item.label),
      item.checked ? icon("check", 16) : null,
    );
    line.type = "button";
    line.disabled = Boolean(item.disabled);
    line.setAttribute("role", item.checked === undefined ? "menuitem" : "menuitemcheckbox");
    if (item.checked !== undefined) line.setAttribute("aria-checked", String(Boolean(item.checked)));
    line.addEventListener("click", () => {
      close();
      item.run();
    });
    list.append(line);
  }
  list.addEventListener("keydown", (event) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (!step) return;
    event.preventDefault();
    const lines = [...list.querySelectorAll("button:not(:disabled)")];
    lines[(lines.indexOf(document.activeElement) + step + lines.length) % lines.length]?.focus();
  });
  // Last: it is placed by its size.
  shut = popup(anchor, list);
  return close;
}

// `actions`: `{ label, primary, danger, disabled, run }`. A button closes the dialog once its `run`
// is through, unless that gives `false`; when it throws, the dialog says so and stays. Returns
// `{ close, buttons }`, the buttons in the order of `actions`. It fills a phone, unless `small`.
export function dialog({ title, body, actions = [], small = false, onClose }) {
  const problem = el("p", "dialog-problem");
  problem.setAttribute("role", "alert");
  const cross = el("button", "dialog-close", icon("close", 20));
  cross.type = "button";
  cross.setAttribute("aria-label", "Close");
  const buttons = actions.map((action) => {
    const kind = action.danger ? " danger" : action.primary ? " primary" : "";
    const button = el("button", `dialog-button${kind}`, action.label);
    button.type = "button";
    button.disabled = Boolean(action.disabled);
    button.addEventListener("click", async () => {
      button.disabled = true;
      problem.textContent = "";
      try {
        if (!action.run || (await action.run()) !== false) return node.close();
      } catch (error) {
        problem.textContent = "That did not work. Try again.";
        app.failed(error);
      }
      button.disabled = false;
    });
    return button;
  });
  const content = el(
    "div",
    "dialog-content",
    el("header", "dialog-header", el("h2", "dialog-title", title), cross),
    el("div", "dialog-body", body),
    problem,
    buttons.length > 0 ? el("footer", "dialog-actions", ...buttons) : null,
  );
  const node = modal(small ? "dialog small" : "dialog", content, onClose);
  node.setAttribute("aria-label", title);
  cross.addEventListener("click", () => node.close());
  return { close: () => node.close(), buttons };
}

// Asks before something that cannot be taken back, or that reaches others. `action` is the word on
// the button that does it. True only when that one was pressed.
export function confirm({ title, text, action, danger = false }) {
  return new Promise((resolve) => {
    let yes = false;
    // On a phone the button opens under the finger that opened it: a quick second tap is no yes.
    const opened = performance.now();
    dialog({
      title,
      small: true,
      body: el("p", "dialog-text", text),
      actions: [
        { label: "Cancel" },
        {
          label: action,
          danger,
          primary: !danger,
          run: () => (performance.now() - opened < CONFIRM_DELAY_MS ? false : void (yes = true)),
        },
      ],
      onClose: () => resolve(yes),
    });
  });
}

// A line at the bottom for a few seconds, with one `action` `{ label, run }` such as Undo.
export function toast(text, action) {
  document.querySelector(".toast")?.remove();
  const node = el("div", "toast", el("span", null, text));
  node.setAttribute("role", "status");
  if (action) {
    const button = el("button", "notice-action", action.label);
    button.type = "button";
    button.addEventListener("click", () => {
      node.remove();
      action.run();
    });
    node.append(button);
  }
  document.body.append(node);
  // Above an open dialog, which would hide it.
  node.popover = "manual";
  node.showPopover?.();
  setTimeout(() => node.remove(), TOAST_MS);
}

// Lets the user pick chats, and the people `search(text)` finds: rows as `/api/sidebar` has them.
// `action` is the word on the button. Gives the picked rows, or `null`.
export function pickChats({ title, action, max = Infinity, search }) {
  return new Promise((resolve) => {
    const picked = new Map();
    let found = [];
    let asked = 0;
    let timer = null;
    let answer = null;
    const input = el("input", "picker-input");
    input.type = "search";
    input.placeholder = "Search";
    input.setAttribute("aria-label", "Search");
    const list = el("div", "picker-list");
    const rows = keyedChildren(list);

    function draw() {
      const typed = input.value.trim().toLowerCase();
      const named = (chat) =>
        [chat.title, ...(chat.members || []).map((member) => member.name)].some((name) =>
          (name || "").toLowerCase().includes(typed),
        );
      const local = app.chats().filter(named);
      const known = new Set(local.map((chat) => chat.id));
      const all = [...local, ...found.filter((row) => !known.has(row.id))];
      rows.draw(
        all.map((chat) => {
          const on = picked.has(chat.id);
          return { id: chat.id, shown: [chat.title, on], build: () => line(chat, on) };
        }),
      );
      buttons[0].disabled = picked.size === 0;
    }

    function line(chat, on) {
      const row = el(
        "button",
        "picker-row",
        chatAvatar(chat, PICKER_AVATAR_SIZE),
        el("span", "menu-label", chat.title || ""),
        on ? icon("check", 16) : null,
      );
      row.type = "button";
      row.setAttribute("aria-pressed", String(on));
      row.addEventListener("click", () => {
        const on = picked.delete(chat.id);
        // Of one, the next pick takes its place.
        if (max === 1) picked.clear();
        if (!on && picked.size < max) picked.set(chat.id, chat);
        draw();
      });
      return row;
    }

    input.addEventListener("input", () => {
      draw();
      if (!search) return;
      clearTimeout(timer);
      const mine = ++asked;
      timer = setTimeout(async () => {
        try {
          const rows = input.value.trim() ? await search(input.value.trim()) : [];
          if (mine !== asked) return;
          found = rows;
          draw();
        } catch (error) {
          app.failed(error);
        }
      }, SEARCH_DEBOUNCE_MS);
    });
    const { buttons } = dialog({
      title,
      body: el("div", "picker", input, list),
      actions: [{ label: action, primary: true, run: () => void (answer = [...picked.values()]) }],
      onClose: () => resolve(answer),
    });
    draw();
    input.focus();
  });
}

// `open(point)` after a long press on a touch screen. The click that ends the press does nothing:
// the menu opens under the finger, and lifting it there is no choice of what is under it.
export function onLongPress(node, open) {
  let timer = null;
  let start = null;
  const stop = () => clearTimeout(timer);
  const swallow = (event) => {
    event.preventDefault();
    event.stopPropagation();
  };
  // The click comes right after the finger lifts, if at all.
  const lifted = () => {
    for (const end of LIFT_EVENTS) window.removeEventListener(end, lifted, true);
    setTimeout(() => window.removeEventListener("click", swallow, true), LIFT_CLICK_MS);
  };
  node.classList.add("pressable");
  node.addEventListener("pointerdown", (event) => {
    stop();
    if (event.pointerType !== "touch") return;
    start = { x: event.clientX, y: event.clientY };
    timer = setTimeout(() => {
      window.addEventListener("click", swallow, true);
      for (const end of LIFT_EVENTS) window.addEventListener(end, lifted, true);
      open(start);
    }, LONG_PRESS_MS);
  });
  node.addEventListener("pointermove", (event) => {
    if (start && Math.hypot(event.clientX - start.x, event.clientY - start.y) > LONG_PRESS_SLOP) stop();
  });
  for (const end of LIFT_EVENTS) node.addEventListener(end, stop);
  // Android's own menu for a long press.
  node.addEventListener("contextmenu", (event) => {
    if (event.pointerType === "touch") event.preventDefault();
  });
}
