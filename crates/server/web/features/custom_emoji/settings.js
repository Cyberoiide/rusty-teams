// "Custom emoji" in Settings: the pack, with a search, Delete, "Add emoji" and "Add alias".
import { api } from "../../api.js";
import { el, icon } from "../../dom.js";
import { app } from "../../registry.js";
import { confirm, dialog } from "../../ui.js";
import {
  MAX_BYTES,
  SAID,
  TYPES,
  aliasesOf,
  art,
  artUrl,
  nameAllowed,
  nameField,
  onChange,
  pack,
  refusal,
  reload,
} from "./pack.js";

function button(label, glyph, run, className = "custom-emoji-button") {
  const node = el("button", className, glyph ? icon(glyph, 16) : null, el("span", null, label));
  node.type = "button";
  node.addEventListener("click", run);
  return node;
}

// A name from a file name: "Party Parrot.gif" gives "party_parrot".
function nameFrom(file) {
  return (file.name || "")
    .replace(/\.[^.]*$/, "")
    .toLowerCase()
    .replace(/[^a-z0-9_+-]+/g, "_")
    .replace(/^[^a-z0-9]+/, "")
    .slice(0, 64);
}

// The checks the server makes again on the bytes.
function fileProblem(file) {
  if (!file) return "Choose a picture first.";
  if (!TYPES.includes(file.type)) return SAID.type;
  return file.size > MAX_BYTES ? SAID.weight : "";
}

function base64(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result).split(",")[1] || "");
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
}

async function remove(name) {
  const aliases = aliasesOf(name);
  const also = aliases.length > 0 ? ` Its aliases go too: ${aliases.map((one) => `:${one}:`).join(", ")}.` : "";
  const yes = await confirm({
    title: "Delete emoji?",
    text: `:${name}: leaves your emoji.${also}`,
    action: "Delete",
    danger: true,
  });
  if (!yes) return;
  try {
    await api("DELETE", "/api/custom-emoji", { name });
  } catch (error) {
    app.failed(error);
  }
  await reload();
}

function addEmoji() {
  let file = null;
  let source = "upload";
  let preview = null;
  const { input, problem } = nameField();
  const chooser = el("input", "custom-emoji-file");
  chooser.type = "file";
  chooser.accept = TYPES.join(",");
  chooser.setAttribute("aria-label", "Choose a picture");
  const picture = el("div", "custom-emoji-preview-box");
  picture.hidden = true;
  const choose = button("Choose a file", "upload", () => chooser.click());

  function take(chosen, from) {
    if (!chosen) return;
    file = chosen;
    source = from;
    problem.textContent = fileProblem(file);
    if (preview) URL.revokeObjectURL(preview);
    preview = URL.createObjectURL(file);
    const image = el("img", "custom-emoji-preview");
    image.alt = "";
    image.src = preview;
    picture.replaceChildren(image);
    picture.hidden = false;
    if (!input.value) input.value = nameFrom(file);
  }

  chooser.addEventListener("change", () => take(chooser.files[0], "upload"));
  const body = el(
    "div",
    "custom-emoji-form",
    el("div", "custom-emoji-choose", choose, el("span", "custom-emoji-muted", "or paste an image"), chooser),
    picture,
    input,
    problem,
  );
  body.addEventListener("paste", (event) => {
    const pasted = [...(event.clipboardData?.files || [])].find((one) => one.type.startsWith("image/"));
    if (!pasted) return;
    event.preventDefault();
    take(pasted, "paste");
  });
  dialog({
    title: "Add emoji",
    small: true,
    body,
    onClose: () => preview && URL.revokeObjectURL(preview),
    actions: [
      { label: "Cancel" },
      {
        label: "Add",
        primary: true,
        async run() {
          const name = input.value.trim();
          const wrong = fileProblem(file);
          problem.textContent = wrong;
          if (wrong || !nameAllowed(name, problem)) return false;
          try {
            await api("POST", "/api/custom-emoji", { name, data: await base64(file), source });
          } catch (error) {
            return refusal(error, problem);
          }
          await reload();
        },
      },
    ],
  });
  input.focus();
}

function addAlias() {
  const { input, problem } = nameField();
  const targets = pack().filter((row) => !row.alias_of);
  const select = el("select", "custom-emoji-target custom-emoji-field");
  select.setAttribute("aria-label", "Emoji it stands for");
  for (const row of targets) {
    const option = el("option", null, `:${row.name}:`);
    option.value = row.name;
    select.append(option);
  }
  dialog({
    title: "Add alias",
    small: true,
    body: el(
      "div",
      "custom-emoji-form",
      el("p", "custom-emoji-muted", "Another name for one of your emoji."),
      input,
      select,
      problem,
    ),
    actions: [
      { label: "Cancel" },
      {
        label: "Add",
        primary: true,
        disabled: targets.length === 0,
        async run() {
          const name = input.value.trim();
          if (!nameAllowed(name, problem)) return false;
          try {
            await api("POST", "/api/custom-emoji", { name, alias_of: select.value });
          } catch (error) {
            return refusal(error, problem);
          }
          await reload();
        },
      },
    ],
  });
  input.focus();
}

function row(entry) {
  const shown = entry.alias_of ? entry.alias_of : entry.name;
  return el(
    "div",
    "custom-emoji-item",
    el("span", "custom-emoji-item-art", art(artUrl(shown), entry.name, "custom-emoji-item-picture")),
    el(
      "span",
      "custom-emoji-item-text",
      el("span", "custom-emoji-item-name", `:${entry.name}:`),
      entry.alias_of ? el("span", "custom-emoji-muted", `alias of :${entry.alias_of}:`) : null,
    ),
    button("Delete", "delete", () => remove(entry.name), "custom-emoji-delete"),
  );
}

export function settingsSection() {
  const search = el("input", "custom-emoji-search custom-emoji-field");
  search.type = "search";
  search.placeholder = "Search your emoji";
  search.setAttribute("aria-label", "Search your emoji");
  const list = el("div", "custom-emoji-list");
  const alias = button("Add alias", "add", addAlias);

  function draw() {
    const typed = search.value.trim().toLowerCase();
    const rows = pack().filter((entry) => entry.name.includes(typed) || (entry.alias_of || "").includes(typed));
    const none = pack().length === 0 ? "No custom emoji yet. Add one, or take one from a message." : "No emoji found";
    list.replaceChildren(...(rows.length > 0 ? rows.map(row) : [el("p", "custom-emoji-empty", none)]));
    alias.disabled = !pack().some((entry) => !entry.alias_of);
  }

  search.addEventListener("input", draw);
  onChange(draw);
  draw();
  reload();
  return el(
    "div",
    "custom-emoji-settings",
    el("div", "custom-emoji-toolbar", search, button("Add emoji", "add", addEmoji), alias),
    list,
  );
}
