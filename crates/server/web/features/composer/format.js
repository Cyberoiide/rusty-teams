// The formatting toolbar (desktop format_toolbar.rs, composer/table.rs). The box is plain text: the
// buttons write Markdown around the selection, which the server turns into Teams formatting
// (Draft::from_markdown). The toggle shows or hides the row.
import { el, icon } from "../../dom.js";
import { composerButtons, composerHooks, composerParts } from "../../registry.js";
import { dialog, popup } from "../../ui.js";
import { buttonOf, edit, fill, inChat } from "./shared.js";

const SHOW = "Show Formatting options (Ctrl+Shift+X)";
const HIDE = "Hide Formatting options (Ctrl+Shift+X)";
// The desktop's size picker.
const TABLE_COLUMNS = 7;
const TABLE_ROWS = 5;
const TABLE_LABEL = "Insert %{columns}x%{rows} table";
const LINKS = new Set(["http:", "https:", "mailto:"]);

const rows = new WeakMap();

function selection(composer) {
  const { input } = composer;
  return { start: input.selectionStart, end: input.selectionEnd, text: input.value.slice(input.selectionStart, input.selectionEnd) };
}

// `mark` around the selection, which stays selected. Marks hold within one line and with no space
// inside them (core/src/draft/shortcuts.rs), so each line gets its own, and a list keeps its markers.
function wrap(composer, mark) {
  const { start, end, text } = selection(composer);
  if (text.trim() === "") return edit(composer, end, end, mark + mark, [mark.length, mark.length]);
  const lines = text.split("\n").map((line) => line.match(/^(\s*(?:(?:[-*>]|#+|\d+\.)\s+)*)(.*?)(\s*)$/s).slice(1));
  const marked = lines.map(([lead, words, tail]) => lead + (words && mark + words + mark) + tail).join("\n");
  const first = lines[0][0].length + mark.length;
  edit(composer, start, end, marked, lines.length > 1 ? [0, marked.length] : [first, first + lines[0][1].length]);
}

// Each line the selection touches gets `prefix(index)` in front.
function prefixLines(composer, prefix) {
  const { value, selectionStart, selectionEnd } = composer.input;
  const start = value.lastIndexOf("\n", selectionStart - 1) + 1;
  const found = value.indexOf("\n", selectionEnd);
  const end = found < 0 ? value.length : found;
  const text = value
    .slice(start, end)
    .split("\n")
    .map((line, index) => prefix(index) + line)
    .join("\n");
  edit(composer, start, end, text, [text.length, text.length]);
}

// `text` on lines of its own, with `select` inside it selected.
function block(composer, text, select) {
  const { value, selectionStart: start, selectionEnd: end } = composer.input;
  const lead = start > 0 && value[start - 1] !== "\n" ? "\n" : "";
  const tail = end < value.length && value[end] !== "\n" ? "\n" : "";
  edit(composer, start, end, `${lead}${text}${tail}`, [lead.length + select[0], lead.length + select[1]]);
}

function codeBlock(composer) {
  const { text } = selection(composer);
  block(composer, `\`\`\`\n${text}\n\`\`\``, [4, 4 + text.length]);
}

// A Markdown table with an empty header line and `rows - 1` lines under it.
export function markdownTable(columns, rows) {
  const line = (cell) => `|${Array(columns).fill(cell).join("|")}|`;
  return [line("   "), line(" --- "), ...Array(Math.max(rows - 1, 0)).fill(line("   "))].join("\n");
}

function insertTable(composer, anchor) {
  const grid = el("div", "composer-table-grid");
  const label = el("div", "composer-table-label", fill(TABLE_LABEL, { columns: 1, rows: 1 }));
  const cells = [];
  const cover = (columns, rows) => {
    label.textContent = fill(TABLE_LABEL, { columns, rows });
    for (const cell of cells) cell.classList.toggle("composer-on", cell.dataset.columns <= columns && cell.dataset.rows <= rows);
  };
  for (let row = 1; row <= TABLE_ROWS; row++) {
    for (let column = 1; column <= TABLE_COLUMNS; column++) {
      const cell = el("button", "composer-table-cell");
      cell.type = "button";
      cell.dataset.columns = column;
      cell.dataset.rows = row;
      cell.setAttribute("aria-label", fill(TABLE_LABEL, { columns: column, rows: row }));
      cell.addEventListener("pointerenter", () => cover(column, row));
      cell.addEventListener("focus", () => cover(column, row));
      cell.addEventListener("click", () => {
        close();
        block(composer, markdownTable(column, row), [2, 2]);
      });
      cells.push(cell);
      grid.append(cell);
    }
  }
  cover(1, 1);
  const close = popup(anchor, el("div", "composer-table-picker", grid, label));
}

function insertLink(composer) {
  const { start, end, text } = selection(composer);
  const words = el("input", "composer-link-text");
  words.value = text;
  words.placeholder = "Text to display";
  words.setAttribute("aria-label", "Text to display");
  const address = el("input", "composer-link-url");
  address.type = "url";
  address.placeholder = "Paste or type a link";
  address.setAttribute("aria-label", "Paste or type a link");
  const problem = el("p", "composer-link-problem");
  const apply = () => {
    let url = null;
    try {
      url = new URL(address.value.trim());
    } catch {
      url = null;
    }
    if (!url || !LINKS.has(url.protocol)) {
      problem.textContent = "Only http, https and mailto links";
      return false;
    }
    const shown = words.value.trim() || address.value.trim();
    edit(composer, start, end, `[${shown}](${url.href})`);
  };
  const { buttons } = dialog({
    title: "Link",
    small: true,
    body: el("div", "composer-link", words, address, problem),
    actions: [{ label: "Apply", primary: true, run: apply }],
    onClose: () => composer.input.focus(),
  });
  // Enter in the dialog applies the link: it only edits the box.
  for (const input of [words, address]) {
    input.addEventListener("keydown", (event) => {
      if (event.key !== "Enter") return;
      event.preventDefault();
      buttons[0].click();
    });
  }
  (text ? address : words).focus();
}

// Letters as the desktop draws them, else a symbol.
const TOOLS = [
  { id: "bold", label: "Bold (Ctrl+B)", letter: "B", run: (c) => wrap(c, "**") },
  { id: "italic", label: "Italic (Ctrl+I)", letter: "I", run: (c) => wrap(c, "_") },
  { id: "strike", label: "Strikethrough (Ctrl+Alt+X)", letter: "S", run: (c) => wrap(c, "~~") },
  { id: "code", label: "Code", icon: "code", run: (c) => wrap(c, "`") },
  { id: "code-block", label: "Code block", icon: "code_blocks", run: codeBlock },
  { id: "bulleted", label: "Bulleted list", icon: "format_list_bulleted", run: (c) => prefixLines(c, () => "- ") },
  { id: "numbered", label: "Numbered list", icon: "format_list_numbered", run: (c) => prefixLines(c, (i) => `${i + 1}. `) },
  { id: "quote", label: "Quote", icon: "format_quote", run: (c) => prefixLines(c, () => "> ") },
  { id: "link", label: "Link", icon: "link", run: insertLink },
  { id: "table", label: "Insert table", icon: "table", run: insertTable },
];

function toggle(composer) {
  const row = rows.get(composer);
  if (!row) return;
  row.hidden = !row.hidden;
  const button = buttonOf(composer, "format");
  if (button) {
    const label = row.hidden ? SHOW : HIDE;
    button.title = label;
    button.setAttribute("aria-label", label);
    button.setAttribute("aria-pressed", String(!row.hidden));
    button.classList.toggle("composer-format-on", !row.hidden);
    button.replaceChildren(icon(row.hidden ? "text_format" : "text_format_fill", 20));
  }
  composer.input.focus();
}

composerButtons.push({
  id: "format",
  order: 110,
  label: SHOW,
  icon: "text_format",
  visible: inChat,
  run: (composer) => toggle(composer),
});

composerParts.push({
  id: "format",
  place: "above",
  visible: inChat,
  create(composer) {
    const buttons = TOOLS.map((tool) => {
      const button = el(
        "button",
        `composer-format-button composer-format-${tool.id}`,
        tool.letter ? el("span", "composer-format-letter", tool.letter) : icon(tool.icon, 18),
      );
      button.type = "button";
      button.title = tool.label;
      button.setAttribute("aria-label", tool.label);
      button.addEventListener("mousedown", (event) => event.preventDefault());
      button.addEventListener("click", () => tool.run(composer, button));
      return button;
    });
    const row = el("div", "composer-format-row", ...buttons);
    row.setAttribute("role", "toolbar");
    row.setAttribute("aria-label", "Formatting options");
    row.hidden = true;
    rows.set(composer, row);
    return row;
  },
});

composerHooks.push({
  id: "format",
  keydown(composer, event) {
    if (!inChat(composer) || !(event.ctrlKey || event.metaKey)) return false;
    const key = event.code;
    const run =
      event.shiftKey && !event.altKey && key === "KeyX"
        ? () => toggle(composer)
        : event.altKey && !event.shiftKey && key === "KeyX"
          ? () => wrap(composer, "~~")
          : !event.altKey && !event.shiftKey && key === "KeyB"
            ? () => wrap(composer, "**")
            : !event.altKey && !event.shiftKey && key === "KeyI"
              ? () => wrap(composer, "_")
              : null;
    if (!run) return false;
    event.preventDefault();
    run();
    return true;
  },
});
