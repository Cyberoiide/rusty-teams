// Attachments of a message (desktop attachment_tray.rs, composer/upload.rs, attach_menu.rs): files
// and pictures from the button, a paste or a drop, and the GIFs and stickers of the fun picker. Each
// is a chip above the text until the user sends: a paste or a drop never sends. Files and pictures
// upload at once, so the send only names them. Chips belong to the draft key, in memory.
import { api, sendId } from "../../api.js";
import { el, icon, keyedChildren } from "../../dom.js";
import { app, composerButtons, composerHooks, composerParts, guard } from "../../registry.js";
import { menu, toast } from "../../ui.js";
import { TOUCH, fill, iconButton, inChat } from "./shared.js";

// The server's cap (composer contract), checked here first.
const MAX_MB = 25;
const MAX_BYTES = MAX_MB * 1024 * 1024;
// Per message, for uploads and for GIFs and stickers each (MAX_ATTACHMENTS of the desktop).
const MAX_EACH = 10;
const PICTURES = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"]);
const UPLOAD_LABEL = "Upload from this device";
const EMPTY_FILE = "%{name} is empty.";
const TOO_LARGE = "%{name} is larger than %{size} MB.";
const UPLOAD_FAILED = "Upload failed.";
const UPLOADS_FULL = "Too many attachments are waiting to be sent. Send or remove some, then try again.";
const READ_FAILED = "Could not read %{name}.";
const LIMIT_ONE = "Up to %{max} attachments per message. 1 file was not added.";
const LIMIT_MANY = "Up to %{max} attachments per message. %{dropped} files were not added.";
const NOT_SENT = "The attachments were not sent. Add them again.";
// A drag that stops coming is over: dragleave also fires between the page's own nodes.
const DRAG_GONE_MS = 150;

// Draft key to its chips: `{ kind, name, size, file, thumb, state, problem, uploadId, chatId, key,
// object, sending, removed }`. `state` is "uploading", "failed" or "done" for files and pictures.
const trays = new Map();
// The boxes that show a tray: `{ composer, draw }`.
const trayViews = new Set();
let made = 0;

const uploads = (chip) => chip.kind === "file" || chip.kind === "picture";
export const chipsOf = (key) => trays.get(key) || [];
const waiting = (chip) => chip.state === "uploading" || chip.state === "failed";

function trayOf(key) {
  if (!trays.has(key)) trays.set(key, []);
  return trays.get(key);
}

function redraw(key) {
  for (const view of trayViews) {
    if (view.composer.key !== key) continue;
    view.draw();
    view.composer.refresh();
  }
}

export function sizeLabel(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

// The file as base64, without the `data:` prefix.
function base64(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result.slice(reader.result.indexOf(",") + 1));
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
}

const uploadPath = (chip, rest = "") => `/api/chats/${encodeURIComponent(chip.chatId)}/uploads${rest}`;

// The server forgets an upload no message takes. Already gone (404) is fine.
function discard(chip) {
  const uid = chip.uploadId;
  chip.uploadId = null;
  if (uid) api("DELETE", uploadPath(chip, `/${encodeURIComponent(uid)}`)).catch((error) => error.status !== 404 && app.failed(error));
}

async function upload(chip) {
  chip.state = "uploading";
  chip.problem = null;
  redraw(chip.key);
  let data;
  try {
    data = await base64(chip.file);
  } catch {
    chip.state = "failed";
    chip.problem = fill(READ_FAILED, { name: chip.name });
    return redraw(chip.key);
  }
  try {
    // A new id each try: the server answers a known id with its first answer.
    const answer = await api("POST", uploadPath(chip), { id: sendId(), name: chip.name, kind: chip.kind, data });
    chip.uploadId = answer.id;
    if (chip.removed) return discard(chip);
    chip.state = "done";
  } catch (error) {
    if (chip.removed) return;
    chip.state = "failed";
    chip.problem = error.code === "too big" ? fill(TOO_LARGE, { name: chip.name, size: MAX_MB }) : error.code === "uploads full" ? UPLOADS_FULL : UPLOAD_FAILED;
    app.failed(error);
  }
  redraw(chip.key);
}

function forget(chip) {
  chip.removed = true;
  if (chip.thumb && chip.thumb.startsWith("blob:")) URL.revokeObjectURL(chip.thumb);
}

function remove(chip) {
  const tray = trayOf(chip.key);
  if (tray.includes(chip)) tray.splice(tray.indexOf(chip), 1);
  forget(chip);
  discard(chip);
  redraw(chip.key);
}

function tooMany(dropped) {
  if (dropped > 0) toast(fill(dropped === 1 ? LIMIT_ONE : LIMIT_MANY, { max: MAX_EACH, dropped }));
}

// Chips for `files`, which start to upload. Nothing is sent.
export function addFiles(composer, files) {
  if (!inChat(composer) || composer.chatId === null || files.length === 0) return;
  const { key, chatId } = composer;
  const tray = trayOf(key);
  let room = MAX_EACH - tray.filter(uploads).length;
  let dropped = 0;
  for (const file of files) {
    const name = file.name || "file";
    if (file.size === 0) {
      toast(fill(EMPTY_FILE, { name }));
      continue;
    }
    if (file.size > MAX_BYTES) {
      toast(fill(TOO_LARGE, { name, size: MAX_MB }));
      continue;
    }
    if (room === 0) {
      dropped += 1;
      continue;
    }
    room -= 1;
    const kind = PICTURES.has(file.type) ? "picture" : "file";
    const chip = { id: ++made, kind, name, size: file.size, file, key, chatId };
    if (kind === "picture") chip.thumb = URL.createObjectURL(file);
    tray.push(chip);
    upload(chip);
  }
  tooMany(dropped);
  redraw(key);
}

// A GIF or sticker of the fun picker: `object` goes out as the contract has it, `thumb` shows it.
export function addObject(composer, object, thumb) {
  if (composer.chatId === null) return;
  const tray = trayOf(composer.key);
  if (tray.filter((chip) => !uploads(chip)).length >= MAX_EACH) return tooMany(1);
  tray.push({ id: ++made, kind: object.kind, name: object.title || object.kind, object, thumb, key: composer.key });
  redraw(composer.key);
  composer.input.focus();
}

function chipNode(chip) {
  const remover = iconButton("composer-chip-remove", "close", `Remove ${chip.name}`, () => remove(chip), 14);
  remover.disabled = Boolean(chip.sending);
  const retry =
    chip.state === "failed"
      ? iconButton("composer-chip-retry", "refresh", "Try again", () => upload(chip), 14)
      : null;
  const status =
    chip.state === "uploading" ? "Uploading ..." : chip.state === "failed" ? chip.problem : null;
  const states = { uploading: " composer-chip-uploading", failed: " composer-chip-failed" };
  if (chip.thumb) {
    const picture = el("img", "composer-chip-thumb");
    picture.src = chip.thumb;
    picture.alt = chip.name;
    const said = status ? el("div", "composer-chip-status", status) : null;
    return el("div", `composer-chip composer-chip-picture${states[chip.state] || ""}`, picture, said, el("div", "composer-chip-tools", retry, remover));
  }
  const detail = status || sizeLabel(chip.size);
  return el(
    "div",
    `composer-chip composer-chip-file${states[chip.state] || ""}`,
    el("span", "composer-chip-badge", icon("description", 18)),
    el("div", "composer-chip-text", el("div", "composer-chip-name", chip.name), el("div", "composer-chip-detail", detail)),
    retry,
    remover,
  );
}

function pick(composer, { accept = "", capture = null }) {
  const input = el("input", "composer-file-input");
  input.type = "file";
  input.hidden = true;
  input.multiple = !capture;
  if (accept) input.accept = accept;
  if (capture) input.setAttribute("capture", capture);
  input.addEventListener("change", () => {
    addFiles(composer, [...input.files]);
    input.remove();
  });
  input.addEventListener("cancel", () => input.remove());
  document.body.append(input);
  input.click();
}

composerButtons.push({
  id: "attach",
  order: 130,
  label: "Attach file",
  icon: "attach_file",
  visible: inChat,
  run(composer, button) {
    const items = [{ label: UPLOAD_LABEL, icon: "upload", run: () => pick(composer, {}) }];
    if (TOUCH.matches) {
      items.push({ label: "Photo library", icon: "image", run: () => pick(composer, { accept: "image/*" }) });
      items.push({ label: "Camera", icon: "photo_camera", run: () => pick(composer, { accept: "image/*", capture: "environment" }) });
    }
    menu(button, items);
  },
});

composerParts.push({
  id: "attachments",
  place: "above",
  visible: inChat,
  create(composer) {
    const node = el("div", "composer-tray");
    node.hidden = true;
    const chips = keyedChildren(node);
    const draw = () => {
      const list = chipsOf(composer.key);
      node.hidden = list.length === 0;
      chips.draw(list.map((chip) => ({ id: chip.id, shown: [chip.state, chip.problem, Boolean(chip.sending)], build: () => chipNode(chip) })));
    };
    trayViews.add({ composer, draw });
    composer.input.addEventListener("paste", (event) => {
      const files = [...(event.clipboardData?.files || [])];
      // Word and Excel put a picture of the text beside its rich and plain forms: the text is what
      // was copied. A file or an image alone may bring its name as plain text, or an <img> as HTML.
      const has = (type) => event.clipboardData.types.includes(type);
      if (files.length === 0 || (has("text/plain") && (has("text/html") || has("text/rtf")))) return;
      event.preventDefault();
      guard(() => addFiles(composer, files));
    });
    return node;
  },
});

composerHooks.push({
  id: "attachments",
  chat: (composer) => inChat(composer) && redraw(composer.key),
  // A reply or an edit leaves the chips in the tray, for the next message.
  busy: (composer) => inChat(composer) && !composer.mode && chipsOf(composer.key).some(waiting),
  ready: (composer) => inChat(composer) && !composer.mode && chipsOf(composer.key).length > 0,
  payload(composer) {
    if (!inChat(composer) || composer.mode) return {};
    const going = chipsOf(composer.key).filter((chip) => chip.state === "done" || !uploads(chip));
    for (const chip of going) chip.sending = true;
    redraw(composer.key);
    const extra = {};
    const sent = going.filter(uploads).map((chip) => chip.uploadId);
    const objects = going.filter((chip) => !uploads(chip)).map((chip) => chip.object);
    if (sent.length > 0) extra.uploads = sent;
    if (objects.length > 0) extra.objects = objects;
    return extra;
  },
  done(composer, { outcome, code, payload, key }) {
    const ids = new Set(payload.uploads || []);
    const objects = new Set(payload.objects || []);
    if (ids.size === 0 && objects.size === 0) return;
    const tray = trayOf(key);
    for (const chip of [...tray]) {
      const went = uploads(chip) ? ids.has(chip.uploadId) : objects.has(chip.object);
      if (!went) continue;
      chip.sending = false;
      // The server dropped the uploads of a send that went nowhere, but not when it refused a
      // mention, which it checks first. A GIF can always go again.
      if (outcome === "not sent" && (code === "mentions" || !uploads(chip))) continue;
      tray.splice(tray.indexOf(chip), 1);
      forget(chip);
      if (outcome === "not sent") discard(chip);
    }
    if (outcome === "not sent" && code !== "mentions" && ids.size > 0) toast(NOT_SENT);
    redraw(key);
  },
});

// Which box a drop is for: the one it lands on, or the chat's when it lands on the conversation.
function dropTarget(event) {
  const target = event.target instanceof Node ? event.target : null;
  for (const { composer } of trayViews) if (target && composer.element.contains(target)) return composer;
  const chat = app.composer;
  const onChat = target instanceof Element && target.closest(".conversation");
  return onChat && chat && chat.chatId !== null && [...trayViews].some((view) => view.composer === chat) ? chat : null;
}

const hasFiles = (event) => [...(event.dataTransfer?.types || [])].includes("Files");
let dragTimer = null;
let dragOver = null;
function highlight(composer) {
  if (dragOver && dragOver !== composer) dragOver.element.classList.remove("composer-dropping");
  dragOver = composer;
  if (composer) composer.element.classList.add("composer-dropping");
  clearTimeout(dragTimer);
  if (composer) dragTimer = setTimeout(() => highlight(null), DRAG_GONE_MS);
}

// The browser would open a file dropped anywhere on the page, leaving the app.
document.addEventListener("dragover", (event) => {
  if (!hasFiles(event)) return;
  event.preventDefault();
  const composer = dropTarget(event);
  event.dataTransfer.dropEffect = composer ? "copy" : "none";
  highlight(composer);
});
document.addEventListener("drop", (event) => {
  if (!hasFiles(event)) return;
  event.preventDefault();
  const composer = dropTarget(event);
  highlight(null);
  if (composer) guard(() => addFiles(composer, [...event.dataTransfer.files]));
});

