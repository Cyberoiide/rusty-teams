// Sounds and banners for notifications while the app is open, and the "Sounds" settings. The
// sound files are silence made here, a different length for each kind: the length tells which one
// played. The server decides what notifies; the page only plays it, once, and not for the chat on
// the screen.
import { chat } from "../mock.mjs";

const LENGTHS = { message: 100, urgent: 150, mention: 200, reaction: 250, call: 300, alert: 350 };
const KINDS = Object.keys(LENGTHS);
const REFUSED = "This file is not a sound. Use MP3, WAV, OGG or M4A.";

// A WAV file of `ms` of silence: the 44-byte header, then 16-bit mono samples at 8 kHz.
function wav(ms) {
  const rate = 8000;
  const size = (rate * ms) / 1000 * 2;
  const bytes = Buffer.alloc(44 + size);
  bytes.write("RIFF", 0);
  bytes.writeUInt32LE(36 + size, 4);
  bytes.write("WAVEfmt ", 8);
  bytes.writeUInt32LE(16, 16);
  bytes.writeUInt16LE(1, 20);
  bytes.writeUInt16LE(1, 22);
  bytes.writeUInt32LE(rate, 24);
  bytes.writeUInt32LE(rate * 2, 28);
  bytes.writeUInt16LE(2, 32);
  bytes.writeUInt16LE(16, 34);
  bytes.write("data", 36);
  bytes.writeUInt32LE(size, 40);
  return bytes;
}

// A page that opens the settings asks for them.
export function routes(mock) {
  mock.route("GET", "/api/notify-sounds", () => ({ body: { meme: true, muted: false, sounds: {} } }));
}

export default async function ({ mock, page, check, quiet, start, openChat, closeChat }) {
  const server = { meme: true, muted: false, sounds: {} };
  const files = {};
  let version = 1;
  const keep = (kind, bytes) => {
    files[kind] = bytes;
    server.sounds[kind] = { type: "audio/wav", bytes: bytes.length, version: version++ };
  };
  for (const kind of KINDS) keep(kind, wav(LENGTHS[kind]));
  let recent = [];
  mock.route("GET", "/api/notify-sounds", () => ({ body: server }));
  mock.route("GET", "/api/notify-sounds/recent", () => ({ body: { items: recent } }));
  mock.route("PUT", "/api/notify-sounds/settings", ({ body }) => (Object.assign(server, body), { body: server }));
  mock.route("PUT", /^\/api\/notify-sounds\/([a-z]+)$/, ({ params: [kind], body }) => {
    if (kind === "settings") return null;
    const bytes = Buffer.from(body.data, "base64");
    if (bytes.subarray(0, 4).toString() !== "RIFF") return { status: 400, body: { error: REFUSED } };
    keep(kind, bytes);
    return { body: { kind, ...server.sounds[kind] } };
  });
  mock.route("DELETE", /^\/api\/notify-sounds\/([a-z]+)$/, ({ params: [kind] }) => {
    delete server.sounds[kind];
    return { status: 204 };
  });
  mock.route("GET", /^\/api\/notify-sounds\/([a-z]+)\/audio$/, ({ params: [kind] }) =>
    server.sounds[kind] ? { headers: { "content-type": "audio/wav" }, body: files[kind] } : { status: 404, body: { error: "not found" } },
  );

  const is = (name, got, want) => check(name, JSON.stringify(got) === JSON.stringify(want), got);
  let count = 0;
  // One notification, as the server tells it, with its line in the recent list.
  const notify = (kind, chat = "c2", more = {}) => {
    const id = more.id || `n${++count}`;
    recent.unshift({ id, kind, chat, title: `Title ${id}`, body: `Body ${id}`, href: chat ? `#/chat/${chat}` : "#/activity", ...more });
    mock.tell({ type: "notify", data: { id, kind, chat } });
    return id;
  };
  // The length of each sound played since the last look.
  const played = () => page.ev(() => window.played.splice(0));
  // The banner now: its role, title, body and whether it opens; then it is taken away.
  const banners = () =>
    page.ev(() => {
      const shown = [...document.querySelectorAll(".notify-sounds-banner")].map((node) => [
        node.getAttribute("role"),
        node.querySelector(".notify-sounds-title").textContent,
        node.querySelector(".notify-sounds-body")?.textContent ?? null,
        node.querySelector("a.notify-sounds-open")?.getAttribute("href") ?? null,
      ]);
      for (const node of document.querySelectorAll(".notify-sounds-banner")) node.remove();
      return shown;
    });
  const resync = async () => {
    mock.tell({ type: "resync" });
    await quiet();
  };
  const listen = () =>
    page.ev(() => {
      window.played = [];
      // How the audio was at each sound: "running" once a press unlocked it.
      window.states = [];
      const start = AudioBufferSourceNode.prototype.start;
      AudioBufferSourceNode.prototype.start = function (...args) {
        played.push(Math.round(this.buffer.duration * 1000));
        states.push(this.context.state);
        return start.apply(this, args);
      };
    });
  // A real press of the mouse, as a user's, at a point or on the centre of `selector`.
  const press = async (selector, x = 900, y = 450) => {
    if (selector) {
      await page.ev((found) => document.querySelector(found).scrollIntoView({ block: "center" }), selector);
      await quiet();
      [x, y] = await page.ev((found) => {
        const box = document.querySelector(found).getBoundingClientRect();
        return [box.x + box.width / 2, box.y + box.height / 2];
      }, selector);
    }
    for (const type of ["mousePressed", "mouseReleased"]) {
      await page.send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 });
    }
  };

  await start();
  await listen();
  await press();
  await quiet();

  // Meme mode: each kind its own.
  for (const kind of KINDS) {
    notify(kind);
    await quiet();
  }
  is("meme mode: each kind plays its own sound", await played(), KINDS.map((kind) => LENGTHS[kind]));
  is("unlocked by the first press", await page.ev(() => [...new Set(states.splice(0))]), ["running"]);
  is("each shows its banner, the newest in place of the others", await banners(), [["status", "Title n6", "Body n6", "#/chat/c2"]]);

  const id = notify("message");
  await quiet();
  mock.tell({ type: "notify", data: { id, kind: "message", chat: "c2" } });
  await quiet();
  is("the same id twice plays once", await played(), [100]);
  await banners();

  for (let i = 0; i < 20; i++) notify(i === 0 ? "call" : "message");
  await quiet();
  is("twenty at once are one sound", await played(), [300]);
  is("and one banner, the newest", (await banners()).map(([, title]) => title), [`Title n${count}`]);

  server.meme = false;
  await resync();
  for (const kind of KINDS) {
    notify(kind);
    await quiet();
  }
  is("meme mode off: urgent its own, the rest the message sound", await played(), [100, 150, 100, 100, 100, 100]);

  server.meme = true;
  const all = { ...server.sounds };
  delete server.sounds.mention;
  await resync();
  notify("mention");
  await quiet();
  notify("reaction");
  await quiet();
  is("a kind without a file plays the message sound", await played(), [100, 250]);
  server.sounds = {};
  await resync();
  notify("message");
  await quiet();
  notify("urgent");
  await quiet();
  is("no file at all: silent", await played(), []);
  server.sounds = all;
  server.muted = true;
  await resync();
  notify("urgent");
  await quiet();
  is("muted: silent", await played(), []);
  is("but the banner shows, an urgent one as an alert", await banners(), [["alert", `Title n${count}`, `Body n${count}`, "#/chat/c2"]]);
  server.muted = false;
  await resync();

  // The chat on the screen, and a muted one.
  await openChat("c1");
  notify("message", "c1");
  await quiet();
  is("the chat on the screen: no sound, no banner", [await played(), await banners()], [[], []]);
  await page.ev(() => void (location.hash = "#/chat/c1/m5"));
  await quiet();
  notify("mention", "c1");
  await quiet();
  is("nor at one of its messages", [await played(), await banners()], [[], []]);
  notify("mention", "c2");
  await quiet();
  is("another chat meanwhile: both", [await played(), (await banners()).length], [[200], 1]);
  await closeChat();
  notify("message", "c1");
  await quiet();
  is("that chat once it is closed: both", [await played(), (await banners()).length], [[100], 1]);
  mock.chats.c3 = chat("c3", "Quiet crew", undefined, { muted: true });
  mock.tell({ type: "changed", chat: null });
  await quiet();
  notify("mention", "c3");
  await quiet();
  is("a chat the list shows muted: no sound", await played(), []);
  await banners();
  notify("call", "c3");
  await quiet();
  is("but a call from it rings, as in Teams", await played(), [LENGTHS.call]);
  await banners();

  // The banner.
  notify("message", "c2", { title: "Mara Lindqvist", body: "Is the room free at three?" });
  await quiet();
  const looks = await page.ev(() => {
    const banner = document.querySelector(".notify-sounds-banner");
    const box = banner.getBoundingClientRect();
    const close = banner.querySelector(".notify-sounds-close");
    return [banner.textContent, Math.round(box.width), Math.round(innerWidth - box.right), close.getAttribute("aria-label")];
  });
  is("a banner: title and body, top right, a close button", looks, ["Mara LindqvistIs the room free at three?", 360, 16, "Close notification"]);
  await page.ev(() => document.querySelector(".notify-sounds-open").click());
  await quiet();
  is("a click opens its chat and closes it", [await page.ev(() => location.hash), await banners()], ["#/chat/c2", []]);
  await closeChat();
  notify("message", "c1");
  await quiet();
  await page.ev(() => document.querySelector(".notify-sounds-close").click());
  is("the close button closes it", [await banners(), await page.ev(() => location.hash)], [[], "#/"]);
  for (const href of ["https://example.com/", "javascript:alert(1)", null]) {
    notify("alert", null, { href });
    await quiet();
    is(`a banner to ${href} opens nothing`, (await banners()).map(([, , , link]) => link), [null]);
  }
  await played();
  notify("message", "c1");
  await page.ev(() => new Promise((resolve) => setTimeout(resolve, 6500)));
  is("it goes by itself", await banners(), []);

  // A hidden page: the system notification has the sound, when this browser gets them.
  await page.ev(() => Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" }));
  await played();
  notify("reaction");
  await quiet();
  is("hidden, without notifications: the sound, no banner", [await played(), await banners()], [[250], []]);
  await page.ev(() => {
    window.permission = Object.getOwnPropertyDescriptor(Notification, "permission");
    Object.defineProperty(Notification, "permission", { configurable: true, get: () => "granted" });
    const registration = { pushManager: { getSubscription: async () => ({ endpoint: "https://push.example/one" }) } };
    Object.defineProperty(navigator, "serviceWorker", { configurable: true, value: { getRegistration: async () => registration } });
  });
  notify("reaction");
  await quiet();
  is("hidden, with notifications: nothing", [await played(), await banners()], [[], []]);
  await page.ev(() => {
    delete document.visibilityState;
    delete navigator.serviceWorker;
    Object.defineProperty(Notification, "permission", window.permission);
  });

  // The settings.
  delete server.sounds.mention;
  await page.ev(() => void (location.hash = "#/settings"));
  await page.until(() => document.querySelector(".notify-sounds-row") !== null);
  // Asked again as it comes on the screen.
  await page.ev(() => document.querySelector(".notify-sounds-settings").scrollIntoView());
  await quiet();
  const titles = await page.ev(() => [...document.querySelectorAll(".settings-title")].map((node) => node.textContent));
  is("Sounds comes after Notifications", titles[titles.indexOf("Notifications") + 1], "Sounds");
  const rows = () =>
    page.ev(() =>
      [...document.querySelectorAll(".notify-sounds-row")].map((row) => {
        const buttons = [...row.querySelectorAll("button")].filter((node) => !node.hidden && !node.disabled);
        return [row.querySelector(".notify-sounds-label").textContent, buttons.map((node) => node.textContent).join(" ")];
      }),
    );
  const switches = () => page.ev(() => [...document.querySelectorAll(".notify-sounds-switch")].map((node) => node.checked));
  const toast = () =>
    page.ev(() => {
      const text = document.querySelector(".toast")?.textContent;
      document.querySelector(".toast")?.remove();
      return text;
    });
  is("a row per kind, with what it plays", await rows(), [
    ["MessageUploaded, 2 KB", "Play Upload Remove"],
    ["Urgent messageUploaded, 2 KB", "Play Upload Remove"],
    ["@MentionNo sound: uses Message", "Play Upload"],
    ["Reaction to my messageUploaded, 4 KB", "Play Upload Remove"],
    ["Incoming callUploaded, 5 KB", "Play Upload Remove"],
    ["Other activityUploaded, 6 KB", "Play Upload Remove"],
  ]);
  is("the switches as the server says", await switches(), [true, true]);
  is("the names say which row", await page.ev(() => document.querySelectorAll(".notify-sounds-row")[2].querySelector("button").getAttribute("aria-label")), "Play: @Mention");

  const choose = (index, bytes, name, size) =>
    page.ev(
      (at, list, called, length) => {
        const input = document.querySelectorAll(".notify-sounds-file")[at];
        const moved = new DataTransfer();
        const content = length ? new Uint8Array(length) : new Uint8Array(list);
        moved.items.add(new File([content], called, { type: "audio/wav" }));
        input.files = moved.files;
        input.dispatchEvent(new Event("change"));
      },
      index, [...bytes], name, size,
    );
  const boom = wav(200);
  mock.take();
  await choose(2, boom, "boom.wav");
  await quiet();
  const puts = mock.take().filter(({ line }) => line.startsWith("PUT"));
  is("an upload sends the file as base64", puts, [{ line: "PUT /api/notify-sounds/mention", body: { data: boom.toString("base64") } }]);
  is("and the row shows it", (await rows())[2], ["@MentionUploaded, 3 KB", "Play Upload Remove"]);
  await choose(2, Buffer.from("not a sound"), "notes.txt");
  await quiet();
  is("a refused file: the server's sentence", [await toast(), (await rows())[2]], [REFUSED, ["@MentionUploaded, 3 KB", "Play Upload Remove"]]);
  await choose(2, [], "long.wav", 600 * 1024);
  await quiet();
  const sent = mock.take().filter(({ line }) => line.startsWith("PUT"));
  is("a file over 512 KB is not sent", [await toast(), sent.length], ["This sound is over 512 KB. Choose a shorter one.", 1]);
  await page.ev(() => document.querySelectorAll(".notify-sounds-row")[2].querySelectorAll("button")[2].click());
  await quiet();
  is("Remove removes it", [mock.take().filter(({ line }) => line.startsWith("DELETE")).map(({ line }) => line), (await rows())[2]], [
    ["DELETE /api/notify-sounds/mention"],
    ["@MentionNo sound: uses Message", "Play Upload"],
  ]);
  const message = server.sounds.message;
  await page.ev(() => document.querySelectorAll(".notify-sounds-row")[0].querySelectorAll("button")[2].click());
  await quiet();
  is("without a message sound: nothing to play", (await rows()).slice(0, 3).map(([text, buttons]) => [text, buttons]), [
    ["MessageNo sound", "Upload"],
    ["Urgent messageUploaded, 2 KB", "Play Upload Remove"],
    ["@MentionNo sound: uses Message", "Upload"],
  ]);
  server.sounds.message = message;
  mock.take();

  // The switches: what the server answered counts.
  await page.ev(() => document.querySelectorAll(".notify-sounds-switch")[0].click());
  await quiet();
  const off = mock.take().filter(({ line }) => line.startsWith("PUT"));
  is("Play sounds off: muted", [off.map(({ body }) => body), await switches()], [[{ muted: true }], [false, true]]);
  notify("message");
  await quiet();
  is("then nothing plays", await played(), []);
  await banners();
  await page.ev(() => document.querySelectorAll(".notify-sounds-switch")[0].click());
  await page.ev(() => document.querySelectorAll(".notify-sounds-switch")[1].click());
  await quiet();
  is("on again, and meme mode off", [mock.take().filter(({ line }) => line.startsWith("PUT")).map(({ body }) => body), await switches()], [
    [{ muted: false }, { meme: false }],
    [true, false],
  ]);
  const refusing = mock.route("PUT", "/api/notify-sounds/settings", () => ({ status: 500, body: { error: "store" } }));
  await page.ev(() => document.querySelectorAll(".notify-sounds-switch")[1].click());
  await quiet();
  is("not saved: it goes back", [await toast(), await switches()], ["Not saved", [true, false]]);
  refusing();

  // Play, before any notification: the click itself unlocks the audio.
  await page.send("Page.reload");
  await page.until(() => document.querySelector(".notify-sounds-row") !== null);
  await quiet();
  await listen();
  await press(".notify-sounds-row:nth-child(2) .notify-sounds-button");
  await quiet();
  is("Play plays the row's sound in a fresh page", [await played(), await page.ev(() => states.splice(0))], [[150], ["running"]]);
  await press(".notify-sounds-row:nth-child(3) .notify-sounds-button");
  await quiet();
  is("a row without a file plays the message sound", await played(), [100]);

  // A phone.
  await page.size(390, 844, true);
  await quiet();
  const phone = await page.ev(() => {
    const section = document.querySelector(".notify-sounds-settings");
    const buttons = [...section.querySelectorAll("button")].filter((node) => !node.hidden);
    return [section.scrollWidth <= section.clientWidth, buttons.every((node) => node.getBoundingClientRect().right <= innerWidth && node.getBoundingClientRect().height >= 44)];
  });
  is("a phone: the rows fit, buttons for a finger", phone, [true, true]);
  notify("message", "c1");
  await quiet();
  const top = await page.ev(() => {
    const box = document.querySelector(".notify-sounds-banner").getBoundingClientRect();
    return [Math.round(box.left), Math.round(innerWidth - box.right), box.top < 60];
  });
  is("the banner across the top", top, [8, 8, true]);
  await banners();
  await page.size(1440, 900);
}
