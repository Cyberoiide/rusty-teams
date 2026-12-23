// "Sounds" in the settings: the two switches, then one row per kind with Play, Upload and Remove.
// What it shows comes from the server's answers, never from what was asked.
import { api } from "../../api.js";
import { el, icon } from "../../dom.js";
import { app } from "../../registry.js";
import { toast } from "../../ui.js";
import { KINDS, PATH, changed, current, load, onChange, preview, take } from "./sound.js";

// The server's limit: a bigger file is not sent at all.
const MAX_BYTES = 512 * 1024;
const ACCEPT = ".mp3,.wav,.ogg,.m4a,audio/*";

// The server's sentence when it refused the request, else `fallback`.
const said = (error, fallback) => (error.status === 400 && error.code) || fallback;

function switchLine(label, detail, onSwitch) {
  const input = el("input", "notify-sounds-switch");
  input.type = "checkbox";
  input.setAttribute("role", "switch");
  input.addEventListener("change", () => onSwitch(input.checked));
  const text = el("span", "notify-sounds-label", label, detail ? el("span", "notify-sounds-hint", detail) : null);
  return { input, line: el("label", "notify-sounds-setting", text, input) };
}

function button(label, glyph, name, run) {
  const node = el("button", "notify-sounds-button", icon(glyph, 16), el("span", null, label));
  node.type = "button";
  node.setAttribute("aria-label", `${label}: ${name}`);
  node.addEventListener("click", run);
  return node;
}

function base64(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result).split(",")[1] || "");
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
}

function kindRow(kind, name, redraw) {
  let busy = false;
  const status = el("span", "notify-sounds-hint");
  const chooser = el("input", "notify-sounds-file");
  chooser.type = "file";
  chooser.accept = ACCEPT;
  chooser.hidden = true;
  chooser.setAttribute("aria-label", `Choose a sound: ${name}`);
  const play = button("Play", "play_arrow", name, () => preview(kind));
  const upload = button("Upload", "upload", name, () => chooser.click());
  const remove = button("Remove", "delete", name, () =>
    write(() => api("DELETE", `${PATH}/${kind}`).then(() => changed(kind, null)), "Not removed"),
  );

  async function write(work, fallback) {
    busy = true;
    redraw();
    try {
      await work();
    } catch (error) {
      app.failed(error);
      toast(said(error, fallback));
    }
    busy = false;
    redraw();
    // Remove is gone once its file is.
    if (document.activeElement === document.body) upload.focus();
  }

  chooser.addEventListener("change", () => {
    const [file] = chooser.files;
    chooser.value = "";
    if (!file) return;
    if (file.size > MAX_BYTES) return toast("This sound is over 512 KB. Choose a shorter one.");
    write(async () => changed(kind, await api("PUT", `${PATH}/${kind}`, { data: await base64(file) })), "Not uploaded");
  });

  const node = el(
    "div",
    "notify-sounds-row",
    el("span", "notify-sounds-label", name, status),
    el("span", "notify-sounds-actions", play, upload, remove),
    chooser,
  );

  function draw(known) {
    const own = known?.sounds[kind];
    if (own) status.textContent = `Uploaded, ${Math.max(1, Math.round(own.bytes / 1024))} KB`;
    else status.textContent = kind === "message" ? "No sound" : "No sound: uses Message";
    play.disabled = busy || !(own || known?.sounds.message);
    upload.disabled = busy || !known;
    remove.disabled = busy;
    remove.hidden = !own;
  }
  return { node, draw };
}

export function settingsSection() {
  const sounds = switchLine("Play sounds", null, (on) => save({ muted: !on }));
  const meme = switchLine(
    "Meme mode",
    "Each kind plays its own sound. Off: only urgent messages sound different.",
    (on) => save({ meme: on }),
  );
  // Its text only when it shows, as the push section's: a hidden failure line still reads as one.
  const note = el("p", "notify-sounds-note");
  note.setAttribute("role", "status");
  note.hidden = true;
  const rows = KINDS.map(([kind, name]) => kindRow(kind, name, draw));
  const element = el(
    "div",
    "notify-sounds-settings",
    note,
    sounds.line,
    meme.line,
    el("div", "notify-sounds-rows", ...rows.map(({ node }) => node)),
    el(
      "p",
      "notify-sounds-hint",
      "On iPhone, notifications while the app is closed use the system sound: browsers cannot play a custom sound there.",
    ),
  );

  function draw() {
    const known = current();
    for (const line of [sounds, meme]) line.input.disabled = !known;
    sounds.input.checked = Boolean(known) && !known.muted;
    meme.input.checked = Boolean(known?.meme);
    for (const row of rows) row.draw(known);
  }

  async function save(wanted) {
    try {
      take(await api("PUT", `${PATH}/settings`, wanted));
    } catch (error) {
      app.failed(error);
      toast(said(error, "Not saved"));
      draw();
    }
  }

  // Each time it comes on the screen: the settings page is built once and kept.
  new IntersectionObserver(async (entries) => {
    if (!entries.at(-1).isIntersecting) return;
    note.hidden = Boolean(await load());
    note.textContent = note.hidden ? "" : "Could not load the sound settings.";
  }).observe(element);
  onChange(draw);
  draw();
  return element;
}
