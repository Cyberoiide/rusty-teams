// The sounds the user uploaded, as the server lists them, and Web Audio to play them. A browser
// plays sound only after a touch or a key: each one resumes the audio, as iOS stops it in the
// background.
import { api } from "../../api.js";
import { app } from "../../registry.js";

export const PATH = "/api/notify-sounds";
export const KINDS = [
  ["message", "Message"],
  ["urgent", "Urgent message"],
  ["mention", "@Mention"],
  ["reaction", "Reaction to my message"],
  ["call", "Incoming call"],
  ["alert", "Other activity"],
];

// What the server said last: `{ meme, muted, sounds }`, `null` before that.
let known = null;
let stale = false;
let asked = 0;
const listeners = [];
let context = null;
// The decoded files, by kind, of the version the server named.
const decoded = new Map();
let ringing = false;
let previewing = null;

export const current = () => known;
export const onChange = (run) => listeners.push(run);

export function take(answer) {
  asked += 1;
  known = answer;
  stale = false;
  for (const run of listeners) run();
}

// A sound of `kind` uploaded (`sound` is its line) or removed (`null`).
export function changed(kind, sound) {
  const sounds = { ...known.sounds };
  if (sound) sounds[kind] = sound;
  else delete sounds[kind];
  take({ ...known, sounds });
}

export async function load() {
  const mine = ++asked;
  try {
    const answer = await api("GET", PATH);
    if (mine === asked) take(answer);
  } catch (error) {
    app.failed(error);
  }
  return known;
}

// Changed on another device meanwhile, maybe: asked again before the next sound.
export function forget() {
  stale = true;
}

function audio() {
  context ||= new AudioContext();
  return context;
}

export function unlock() {
  const running = audio();
  if (running.state !== "running") running.resume().catch(() => {});
}

for (const type of ["pointerdown", "pointerup", "keydown"]) {
  // A touch counts only once the finger is up: pointerup.
  window.addEventListener(type, unlock, true);
}

function decode(kind) {
  const { version } = known.sounds[kind];
  const found = decoded.get(kind);
  if (found?.version === version) return found.work;
  const work = fetch(`${PATH}/${encodeURIComponent(kind)}/audio?v=${encodeURIComponent(version)}`, {
    credentials: "same-origin",
  })
    .then((response) => {
      if (!response.ok) throw new Error(`${kind} sound: ${response.status}`);
      return response.arrayBuffer();
    })
    .then((bytes) => audio().decodeAudioData(bytes));
  work.catch(() => decoded.get(kind)?.work === work && decoded.delete(kind));
  decoded.set(kind, { version, work });
  return work;
}

function start(buffer) {
  const running = audio();
  const source = running.createBufferSource();
  source.buffer = buffer;
  source.connect(running.destination);
  source.start();
  return source;
}

// The file `kind` plays: its own in meme mode, and urgent always; else, or without one, Message's.
function fileFor(kind, meme) {
  const own = meme || kind === "urgent" ? kind : "message";
  if (known.sounds[own]) return own;
  return known.sounds.message ? "message" : null;
}

// Plays the sound of a notification, unless one is playing: twenty at once are one sound. A call
// rings all the same, as it cannot wait.
export async function ring(kind) {
  // Locked audio would hold every sound until the first press, then play them all at once.
  if ((ringing && kind !== "call") || context?.state !== "running") return;
  ringing = true;
  let length = 0;
  try {
    if (!known || stale) await load();
    const file = known && !known.muted && fileFor(KINDS.some(([id]) => id === kind) ? kind : "message", known.meme);
    if (file) length = start(await decode(file)).buffer.duration * 1000;
  } catch (error) {
    app.failed(error);
  }
  setTimeout(() => (ringing = false), length);
}

// The row's Play in the settings: the kind's own file, else Message's, whatever the switches say.
export async function preview(kind) {
  unlock();
  const file = known?.sounds[kind] ? kind : known?.sounds.message ? "message" : null;
  if (!file) return;
  try {
    const buffer = await decode(file);
    previewing?.stop();
    previewing = start(buffer);
  } catch (error) {
    app.failed(error);
  }
}
