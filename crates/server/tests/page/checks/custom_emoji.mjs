// The user's own emoji: drawn in a message and a reaction, typed with `:`, picked, kept in Settings
// and taken from a message.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { chat, text } from "../mock.mjs";

const ASSETS = join(import.meta.dirname, "../../../../app/assets");
const PICTURE = readFileSync(join(ASSETS, "icon/teams-fast-256.png"));
const AMS = "https://de-prod.asyncgw.teams.microsoft.com/v1/objects";
const remote = (id) => `/api/custom-emoji/remote?u=${encodeURIComponent(`${AMS}/${id}/views/imgo`)}`;
const emoji = (name, id) => ({ t: "emoji", name, src: `${AMS}/${id}/views/imgo`, art: remote(id) });
const KEY = `tlcustom-${AMS}/0-test-3/views/imgo#wave`;

export default async function ({ mock, page, check, quiet, start, openChat, count }) {
  const pack = [
    { name: "blob", alias_of: "", content_type: "image/png", width: 32, height: 32, source: "upload", added_ms: 1 },
    { name: "check", alias_of: "", content_type: "image/png", width: 32, height: 32, source: "paste", added_ms: 2 },
    { name: "ok", alias_of: "check", content_type: "", width: 0, height: 0, source: "upload", added_ms: 3 },
  ];
  const picture = () => ({ headers: { "content-type": "image/png" }, body: PICTURE });
  mock.route("GET", "/api/custom-emoji", () => ({ body: { emoji: pack } }));
  mock.route("GET", /^\/api\/custom-emoji\/([^/]+)\/art$/, picture);
  mock.route("GET", "/api/custom-emoji/remote", picture);
  // The server's answer for art whose AMS object is gone. The page draws any failed picture as its
  // text; the Rust test `art_teams_no_longer_has_is_not_found` checks the answer itself.
  mock.route("GET", "/api/custom-emoji/remote", ({ url }) =>
    url.searchParams.get("u").includes("0-test-gone") ? { status: 404, body: { error: "not found" } } : undefined,
  );
  mock.route("POST", "/api/custom-emoji", () => ({ status: 201, body: { name: "x" } }));
  mock.route("DELETE", "/api/custom-emoji", ({ body }) => {
    pack.splice(pack.findIndex((row) => row.name === body.name), 1);
    return { status: 204 };
  });
  const wave = { emoji: KEY, label: "wave", custom: true, art: remote("0-test-3"), count: 1, mine: false, supported: false };
  mock.route("PUT", "/api/chats/c4/messages/m119/custom-reactions", () => {
    Object.assign(wave, { mine: true, count: 2 });
    return { status: 204 };
  });
  mock.route("DELETE", "/api/chats/c4/messages/m119/custom-reactions", () => ({ status: 204 }));
  mock.chats.c4 = chat("c4", "Emoji pack", (i) => text(`pack ${i}`));
  const { messages } = mock.chats.c4;
  messages[117].spans = [{ t: "text", v: "nice " }, emoji("party", "0-test-1"), { t: "text", v: " work" }];
  Object.assign(messages[118], { spans: [emoji("check", "0-test-2")], jumbo: true });
  messages[119].reactions = [wave];
  const gone = { emoji: `tlcustom-${AMS}/0-test-gone/views/imgo`, label: "custom emoji", custom: true, art: remote("0-test-gone"), count: 1, mine: false, supported: false };
  messages[115].reactions = [gone];

  const calls = (line) => mock.take().filter((call) => call.line === line);
  const click = (selector) => page.ev((to) => document.querySelector(to).click(), selector);

  await start();
  await openChat("c4");
  const drawn = await page.ev(() => {
    const inline = document.querySelector("img.custom-emoji-inline");
    const jumbo = document.querySelector(".bubble.custom-emoji-jumbo img.custom-emoji-inline");
    const pill = document.querySelector(".reaction img.custom-emoji-reaction");
    return [inline?.alt, inline?.title, Boolean(jumbo), pill?.alt, inline?.complete && inline.naturalWidth > 0];
  });
  check("an emoji in a message, a jumbo one and a custom reaction are drawn", drawn.join() === ":party:,:party:,true,:wave:,true", drawn);
  await quiet();
  const fallback = await page.ev(() => {
    const row = [...document.querySelectorAll(".msg-row")].find((node) => node.querySelector(".body")?.textContent.startsWith("pack 115"));
    const pill = row?.querySelector(".reaction");
    return [pill?.querySelector(".custom-emoji-text")?.textContent, Boolean(pill?.querySelector("img"))];
  });
  check("a custom reaction whose picture is gone shows its text", fallback.join() === "custom emoji,false", fallback);

  mock.take();
  await click(".reaction:has(img.custom-emoji-reaction)");
  await quiet();
  const put = calls("PUT /api/chats/c4/messages/m119/custom-reactions");
  check("pressing a custom reaction joins it", put.length === 1 && put[0].body.key === KEY && /^[0-9a-f]{32}$/.test(put[0].body.id), put);
  await click(".reaction:has(img.custom-emoji-reaction)");
  await quiet();
  const removed = calls("DELETE /api/chats/c4/messages/m119/custom-reactions");
  check("pressing my own takes it back", removed.length === 1 && JSON.stringify(removed[0].body) === JSON.stringify({ key: KEY }), removed);

  // Real typing: the list opens only for that.
  const type = async (typed) => {
    await page.ev(() => document.querySelector(".composer-input").focus());
    await page.send("Input.insertText", { text: typed });
    await quiet();
  };
  const key = (name) =>
    page.ev((key) => document.querySelector(".composer-input").dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })), name);
  const box = () => page.ev(() => document.querySelector(".composer-input").value);
  const rows = () => page.ev(() => [...document.querySelectorAll(".custom-emoji-typeahead .custom-emoji-row-code")].map((row) => row.textContent));
  await type("hi :");
  const all = await rows();
  check("a `:` shows the pack", all.join() === ":blob:,:check:,:ok:", all);
  await type("bl");
  const found = await rows();
  check("a query gives custom emoji first, then shortcodes", found[0] === ":blob:" && found.length > 1 && found.length <= 10, found);
  mock.take();
  await key("Enter");
  await quiet();
  const inserted = [await box(), calls("POST /api/chats/c4/messages").length, await page.ev(() => document.querySelector(".custom-emoji-typeahead") === null)];
  check("Enter puts the emoji in and sends nothing", inserted.join() === "hi :blob: ,0,true", inserted);
  await type(":o");
  await key("ArrowDown");
  await key("ArrowUp");
  await key("Tab");
  check("an alias gives the emoji it stands for", (await box()) === "hi :blob: :check: ", await box());
  await type(":bl");
  await key("Escape");
  const shut = [await box(), await page.ev(() => document.querySelector(".custom-emoji-typeahead") === null)];
  check("Escape closes the list and leaves the text", shut.join() === "hi :blob: :check: :bl,true", shut);
  await page.ev(() => {
    const input = document.querySelector(".composer-input");
    input.value = ":bl";
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await quiet();
  check("text that was not typed opens nothing", await page.ev(() => document.querySelector(".custom-emoji-typeahead") === null));

  // A lone `:` ends a French sentence: Enter sends it, it does not pick.
  await page.ev(() => {
    const input = document.querySelector(".composer-input");
    input.value = "";
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await quiet();
  mock.take();
  await type("Voici :");
  const listed = (await rows()).length;
  await key("Enter");
  await quiet();
  const posted = calls("POST /api/chats/c4/messages");
  check("Enter after a lone `:` sends the text", listed > 0 && posted.length === 1 && posted[0].body.text === "Voici :" && (await box()) === "", [listed, posted, await box()]);
  await type(":gr");
  await key("Enter");
  await quiet();
  const grin = [await box(), calls("POST /api/chats/c4/messages").length];
  check("Enter after `:gr` puts an emoji in and sends nothing", grin[0] !== "" && !grin[0].includes(":") && grin[1] === 0, grin);

  // Not awaited inside the page: the browser may collect a promise only the test waits for.
  await page.ev(() => void import("/features/custom_emoji/picker.js").then((module) => (window.pickEmoji = module.pickEmoji)));
  await page.until(() => typeof window.pickEmoji === "function");
  const pick = async (search, selector) => {
    await page.ev(() => void (window.picked = pickEmoji(document.querySelector(".composer-input"))));
    await quiet();
    await page.ev((typed) => {
      const input = document.querySelector(".custom-emoji-picker .custom-emoji-search");
      input.value = typed;
      input.dispatchEvent(new Event("input"));
    }, search);
    await page.ev((to) => document.querySelector(to).click(), selector);
    return page.ev(() => window.picked);
  };
  const custom = await pick("ok", ".custom-emoji-picker .custom-emoji-group:not([hidden]) .emoji-choice:not([hidden])");
  check("the picker gives my emoji, an alias resolved", JSON.stringify(custom) === JSON.stringify({ custom: "check" }), custom);
  const glyph = await pick("grinning", ".custom-emoji-picker .custom-emoji-group + .custom-emoji-group .emoji-choice:not([hidden])");
  check("and a Unicode emoji", JSON.stringify(glyph) === JSON.stringify({ glyph: "😀" }), glyph);

  // A real Enter: a button picks on it the way the browser does, with no code of ours.
  const enter = async () => {
    for (const type of ["keyDown", "keyUp"]) {
      await page.send("Input.dispatchKeyEvent", { type, key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, text: type === "keyDown" ? "\r" : undefined });
    }
    await quiet();
  };
  await page.ev(() => void (window.picked = pickEmoji(document.querySelector(".composer-input"))));
  await quiet();
  await page.send("Input.insertText", { text: "grinning" });
  await quiet();
  await enter();
  const focused = await page.ev(() => [
    document.querySelector(".custom-emoji-picker")?.isConnected,
    document.activeElement === document.querySelector(".custom-emoji-picker .emoji-choice:not([hidden])"),
    document.activeElement?.getAttribute("aria-label"),
  ]);
  check("Enter in the search goes to the first result and picks nothing", focused[0] === true && focused[1] === true, focused);
  await enter();
  const chosen = await page.ev(() => window.picked);
  check("Enter on a result picks it", JSON.stringify(chosen) === JSON.stringify({ glyph: "😀" }), chosen);

  // An IME's Enter, both ways browsers tell it: the text is taken, the search keeps the focus.
  await page.ev(() => void pickEmoji(document.querySelector(".composer-input")));
  await quiet();
  const composing = await page.ev(() => {
    const search = document.querySelector(".custom-emoji-picker .custom-emoji-search");
    const enter = (more) => search.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true, ...more }));
    enter({ isComposing: true });
    enter({ keyCode: 229 });
    const kept = document.activeElement === search;
    document.querySelector("dialog[open]").close();
    return kept;
  });
  check("Enter of an IME stays in the search", composing);

  // The React button of message actions, the picker, the server's route, the pill, and back.
  const mine = { emoji: `tlcustom-${AMS}/0-test-4/views/imgo#check`, label: "check", custom: true, art: remote("0-test-4"), count: 1, mine: true, supported: false };
  mock.route("PUT", "/api/chats/c4/messages/m116/custom-reactions", () => {
    messages[116].reactions = [mine];
    return { status: 204 };
  });
  mock.route("DELETE", "/api/chats/c4/messages/m116/custom-reactions", () => {
    messages[116].reactions = [];
    return { status: 204 };
  });
  const row116 = `[...document.querySelectorAll(".msg-row")].find((row) => row.querySelector(".body")?.textContent.startsWith("pack 116"))`;
  const pill116 = () => page.ev(`(() => { const pill = ${row116}.querySelector(".reaction.mine"); const art = pill?.querySelector("img.custom-emoji-reaction"); return [art?.alt, art?.getAttribute("src"), pill?.disabled]; })()`);
  mock.take();
  const reactWithCheck = async () => {
    await page.ev(`${row116}.querySelector(".message-tools button[aria-label='React']").click()`);
    await quiet();
    await click(".custom-emoji-picker .emoji-choice[aria-label=':check:']");
    await quiet();
  };
  await reactWithCheck();
  const reacted = calls("PUT /api/chats/c4/messages/m116/custom-reactions");
  const body = reacted[0]?.body || {};
  check(
    "React with my emoji asks the server once, by name and id",
    reacted.length === 1 && Object.keys(body).sort().join() === "id,name" && body.name === "check" && /^[0-9a-f]{32}$/.test(body.id),
    reacted,
  );
  const pill = await pill116();
  check("its pill shows the picture", JSON.stringify(pill) === JSON.stringify([":check:", remote("0-test-4"), false]), pill);
  await page.ev(`${row116}.querySelector(".reaction.mine").click()`);
  await quiet();
  const undone = calls("DELETE /api/chats/c4/messages/m116/custom-reactions");
  check("a tap on it takes the reaction back", undone.length === 1 && undone[0].body.key === mine.emoji && !(await pill116())[0], undone);
  await reactWithCheck();
  mock.take();
  await reactWithCheck();
  const again = mock.take().filter((call) => /^(PUT|DELETE) /.test(call.line));
  check(
    "picked a second time, it is taken back",
    again.length === 1 && again[0].line === "DELETE /api/chats/c4/messages/m116/custom-reactions" && again[0].body.key === mine.emoji,
    again,
  );
  const said = [];
  for (const answer of [{ status: 502, body: { error: "not sent" } }, { status: 504, body: { error: "maybe sent" } }, { status: 502, body: "proxy" }, { drop: true }]) {
    const back = mock.route("PUT", "/api/chats/c4/messages/m116/custom-reactions", () => answer);
    await reactWithCheck();
    said.push(await page.ev(() => [...document.querySelectorAll(".toast")].at(-1)?.textContent.slice(0, 13)));
    back();
  }
  check("only a reaction that surely failed asks to try again", said.join() === "That did not ,The reaction ,The reaction ,The reaction ", said);

  // Add to my emoji: the message with :party:, which the pack has not got.
  mock.take();
  await page.ev(() => {
    const row = [...document.querySelectorAll(".msg-row")].find((node) => node.querySelector("img[alt=':party:']"));
    row.querySelector(".message-tools button:last-child").click();
  });
  const offered = await page.ev(() => [...document.querySelectorAll(".menu-item")].map((item) => item.textContent));
  await page.ev(() => [...document.querySelectorAll(".menu-item")].find((item) => item.textContent === "Add to my emoji").click());
  const named = await page.ev(() => document.querySelector(".dialog .custom-emoji-name").value);
  await click(".dialog .dialog-button.primary");
  await quiet();
  const added = calls("POST /api/custom-emoji");
  const wanted = { name: "party", url: `${AMS}/0-test-1/views/imgo` };
  check("Add to my emoji posts the name and the picture", named === "party" && JSON.stringify(added[0]?.body) === JSON.stringify(wanted), [offered, added]);
  const jumboMenu = await page.ev(async () => {
    const row = [...document.querySelectorAll(".msg-row")].find((node) => node.querySelector(".custom-emoji-jumbo"));
    const more = row.querySelector(".message-tools button:last-child");
    if (!more) return [];
    more.click();
    const items = [...document.querySelectorAll(".menu-item")].map((item) => item.textContent);
    document.querySelector("dialog[open]").close();
    return items;
  });
  check("not for an emoji the pack has", !jumboMenu.includes("Add to my emoji"), jumboMenu);

  await page.ev(() => void (location.hash = "#/settings"));
  await quiet();
  const list = await page.ev(() => [...document.querySelectorAll(".custom-emoji-item")].map((item) => item.textContent));
  check("Settings list the pack", list.join() === ":blob:Delete,:check:Delete,:ok:alias of :check:Delete", list);
  mock.take();
  await click(".custom-emoji-item .custom-emoji-delete");
  // The confirm takes no press right after it opens.
  await quiet();
  const asked = [await page.ev(() => document.querySelector(".dialog.small .dialog-title")?.textContent), count(mock.take(), "DELETE /api/custom-emoji")];
  await click(".dialog.small .dialog-button.danger");
  await quiet();
  const deleted = calls("DELETE /api/custom-emoji");
  const left = await page.ev(() => document.querySelectorAll(".custom-emoji-item").length);
  check("Delete asks first", asked.join() === "Delete emoji?,0" && deleted[0]?.body.name === "blob" && left === 2, [asked, deleted, left]);

  await page.ev(() => {
    const input = document.querySelector(".custom-emoji-settings .custom-emoji-search");
    input.value = "ok";
    input.dispatchEvent(new Event("input"));
  });
  check("the search finds an alias", (await page.ev(() => document.querySelectorAll(".custom-emoji-item").length)) === 1);
  await click(".custom-emoji-toolbar .custom-emoji-button");
  await page.ev(() => {
    const input = document.querySelector(".dialog .custom-emoji-name");
    input.value = "Bad Name";
  });
  await click(".dialog .dialog-button.primary");
  const refused = await page.ev(() => document.querySelector(".dialog .custom-emoji-problem").textContent);
  check("a picture is asked for before the name", refused === "Choose a picture first.", refused);
  await page.ev(() => document.querySelector("dialog[open]").close());

  await page.size(390, 844, true);
  await quiet();
  const fits = async () =>
    page.ev(() => document.documentElement.scrollWidth <= innerWidth && [...document.querySelectorAll(".custom-emoji-item")].every((item) => item.getBoundingClientRect().right <= innerWidth));
  check("Settings fit a phone", await fits());
  await page.ev(() => void pickEmoji(document.body));
  await quiet();
  const phonePicker = await page.ev(() => {
    const box = document.querySelector(".custom-emoji-picker").getBoundingClientRect();
    const grid = document.querySelector(".custom-emoji-grid:not(:empty)").getBoundingClientRect();
    document.querySelector("dialog[open]").close();
    return box.left >= 0 && box.right <= innerWidth && grid.right <= innerWidth;
  });
  check("the picker fits a phone", phonePicker);
  // A finger opens it to pick: no keyboard over the emoji.
  await page.send("Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: 5 });
  await page.ev(() => void pickEmoji(document.body));
  await quiet();
  const typing = await page.ev(() => {
    const focused = document.activeElement?.matches("input") ?? false;
    document.querySelector("dialog[open]").close();
    return focused;
  });
  await page.send("Emulation.setTouchEmulationEnabled", { enabled: false });
  check("on a touch screen the picker opens without the keyboard", !typing);
}
