// The menu of a message (features/message_actions): each item asks the server once, on its own
// tap; forward and delete ask first; a chat marked unread stays unread; typing shows and is sent.
export function routes(mock) {
  // Every open chat asks who types there.
  mock.route("GET", /^\/api\/chats\/([^/]+)\/typing$/, () => ({ body: { typing: [] } }));
}

const OWN = "m117";
const ANNS = "m119";
const AT = "/api/chats/c1/messages";

export default async function ({ mock, page, check, quiet, hold, start, openChat, count }) {
  const { messages } = mock.chats.c1;
  for (const message of messages) message.copy_text = `message ${message.id.slice(1)}`;
  Object.assign(messages[117], { receipt: { read: true, label: "Seen" } });
  const answers = {
    [`GET ${AT}/${OWN}/state`]: { body: { saved: true, pinned: false } },
    [`GET ${AT}/${ANNS}/state`]: { body: { saved: false, pinned: false } },
    [`GET ${AT}/${OWN}/source`]: { body: { editable: true, text: "message 117" } },
    [`GET ${AT}/${ANNS}/translation`]: { body: { spans: [{ t: "text", v: "the translated text" }] } },
    [`POST ${AT}/${OWN}/forward`]: { body: { sent: ["c2"], not_sent: [], maybe: [] } },
  };
  for (const method of ["GET", "POST", "PUT", "PATCH", "DELETE"]) {
    mock.route(method, /^\/api\/chats\/c1\/messages\/m\d+(\/.*)?$/, ({ url }) => answers[`${method} ${url.pathname}`] || { status: 204 });
  }
  const writes = () => mock.take().filter(({ line }) => !line.startsWith("GET ") && !line.startsWith("SOCKET"));
  const writeLines = () => writes().map(({ line }) => line);
  const row = (id) => `[...document.querySelectorAll(".msg-row")].find((row) => row.querySelector(".body")?.textContent.startsWith("message ${id.slice(1)}"))`;
  const openMenu = async (id, held = 0) => {
    await page.ev(`${row(id)}.querySelector(".message-tools button:last-child").click()`);
    await quiet(held);
  };
  const items = () => page.ev(() => [...document.querySelectorAll(".menu .menu-item")].map((line) => line.textContent));
  const pick = async (label, held = 0) => {
    await page.ev((text) => [...document.querySelectorAll(".menu .menu-item")].find((line) => line.textContent === text).click(), label);
    await quiet(held);
  };
  const press = async (selector, label) => {
    await page.ev(([to, text]) => [...document.querySelectorAll(to)].find((node) => node.textContent === text).click(), [selector, label]);
    await quiet();
  };
  const toastText = () => page.ev(() => document.querySelector(".toast")?.textContent || "");
  const box = () => page.ev(() => document.querySelector(".composer-input").value);
  const enter = () =>
    page.ev(() => document.querySelector(".composer-input").dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
  const type = (value) =>
    page.ev((typed) => {
      const input = document.querySelector(".composer-input");
      input.value = typed;
      input.dispatchEvent(new Event("input"));
    }, value);

  await start();
  await openChat("c1");
  mock.take();
  await openMenu(OWN);
  const own = await items();
  check(
    "an own message: its items, saved state from the server",
    own.join() === "React,Reply,Forward,Copy link,Copy text,Unsave this message,Pin for everyone,Edit,Translate,Delete",
    own,
  );
  check("opening the menu writes nothing", writes().length === 0);
  await page.ev(() => document.querySelector("dialog[open]").close());
  await openMenu(ANNS);
  const others = await items();
  check("someone else's: no edit or delete, mark as unread", !others.includes("Edit") && !others.includes("Delete") && others.includes("Mark as unread"), others);
  await page.ev(() => document.querySelector("dialog[open]").close());
  check("the receipt of an own message", (await page.ev(`${row(OWN)}.querySelector(".message-actions-receipt")?.getAttribute("aria-label")`)) === "Seen");

  // Copy: the clipboard gets the text and Teams' link of the message.
  await page.ev(() => {
    window.copied = [];
    navigator.clipboard.writeText = async (text) => void window.copied.push(text);
  });
  await openMenu(OWN);
  await pick("Copy text");
  await openMenu(OWN);
  await pick("Copy link");
  const copied = await page.ev(() => window.copied);
  check(
    "copy text and copy link",
    copied[0] === "message 117" && copied[1] === "https://teams.microsoft.com/l/message/c1/m117?context=%7B%22contextType%22%3A%22chat%22%7D",
    copied,
  );

  // React from the bar.
  mock.take();
  await page.ev(`${row(ANNS)}.querySelector(".message-tools button").click()`);
  await quiet();
  await press(".emoji-choice", "👍");
  check("a reaction from the picker", writeLines().join() === `PUT ${AT}/${ANNS}/reactions/%F0%9F%91%8D`);

  // Reply and edit go through the message box.
  await openMenu(ANNS);
  await pick("Reply");
  const replying = await page.ev(() => document.querySelector(".mode-title")?.textContent);
  await type("sure");
  await enter();
  await quiet();
  const replied = writes();
  check("a quote reply", replying === "Replying to Ann Other" && replied.length === 1 && replied[0].line === `POST ${AT}/${ANNS}/reply` && replied[0].body.text === "sure", replied);

  await openMenu(OWN);
  await pick("Edit");
  const editing = [await page.ev(() => document.querySelector(".mode-title")?.textContent), await box()];
  await type("message 117, better");
  await enter();
  await quiet();
  const edited = writes();
  check(
    "an edit starts from the server's text",
    editing.join() === "Editing message,message 117" && edited.length === 1 && edited[0].line === `PATCH ${AT}/${OWN}` && edited[0].body.text === "message 117, better",
    [editing, edited],
  );
  answers[`GET ${AT}/${OWN}/source`] = { body: { editable: false } };
  await openMenu(OWN);
  await pick("Edit");
  check("what the box cannot keep is edited in Teams", (await toastText()).startsWith("Edit this in Teams") && !(await page.ev(() => !document.querySelector(".composer-mode").hidden)));

  // Delete asks, and can be undone.
  await openMenu(OWN);
  await pick("Delete");
  await press(".dialog-button", "Cancel");
  check("a delete that is not confirmed does nothing", writes().length === 0);
  await openMenu(OWN);
  await pick("Delete");
  await press(".dialog-button.danger", "Delete");
  const deleted = writeLines();
  await press(".toast .notice-action", "Undo");
  check("a confirmed delete, then Undo", deleted.join() === `DELETE ${AT}/${OWN}` && writeLines().join() === `POST ${AT}/${OWN}/restore`, deleted);

  // Forward names its targets before it goes.
  await openMenu(OWN);
  await pick("Forward");
  await page.until(() => document.querySelector(".picker-row") !== null);
  await press(".picker-row", "BSBen Sample");
  await press(".dialog-button.primary", "Forward");
  const asked = await page.ev(() => document.querySelector("dialog[open] .dialog-text")?.textContent);
  const early = writes().length;
  await press("dialog[open] .dialog-button.primary", "Forward");
  const forwarded = writes();
  check(
    "a forward says where to, then goes once",
    asked === "To: Ben Sample" && early === 0 && forwarded.length === 1 && forwarded[0].body.targets.join() === "c2" && (await toastText()) === "Forwarded to Ben Sample.",
    [asked, forwarded],
  );
  const forwardAgain = async () => {
    await openMenu(OWN);
    await pick("Forward");
    await page.until(() => document.querySelector(".picker-row") !== null);
    await press(".picker-row", "BSBen Sample");
    await press(".dialog-button.primary", "Forward");
    await press("dialog[open] .dialog-button.primary", "Forward");
    return toastText();
  };
  answers[`POST ${AT}/${OWN}/forward`] = { status: 504, body: { error: "maybe sent" } };
  const unclear = await forwardAgain();
  answers[`POST ${AT}/${OWN}/forward`] = { status: 503, body: { error: "teams not signed in" } };
  const refusedForward = await forwardAgain();
  check(
    "a forward without a clear answer may have gone",
    unclear === "Maybe forwarded: check the chats before trying again." && refusedForward === "Not done: Teams is not signed in.",
    [unclear, refusedForward],
  );
  mock.take();

  // Save and pin.
  await openMenu(OWN);
  await pick("Unsave this message");
  await openMenu(OWN);
  await pick("Pin for everyone");
  check("unsave and pin", writeLines().join() === `DELETE ${AT}/${OWN}/saved,PUT ${AT}/${OWN}/pin`);

  // Translate shows the translation in place of the text, and back.
  await openMenu(ANNS);
  await pick("Translate");
  const translated = await page.ev(`[${row(ANNS)}.querySelector(".body").hidden, ${row(ANNS)}.querySelector(".message-actions-translation .body")?.textContent]`);
  await press(".message-actions-link", "See original");
  const original = await page.ev(`[${row(ANNS)}.querySelector(".body").hidden, ${row(ANNS)}.querySelector(".message-actions-translation")]`);
  check("translate and see the original", translated.join() === "true,the translated text" && original.join() === "false," && writes().length === 0, [translated, original]);

  // Mark as unread holds until the chat is opened again.
  await openMenu(ANNS);
  await pick("Mark as unread");
  const unread = writeLines();
  mock.arrive("c1");
  await quiet();
  check("a chat marked unread is not marked read again", unread.join() === `POST ${AT}/${ANNS}/unread` && count(mock.take(), "POST /api/chats/c1/read") === 0, unread);
  await openChat("c2");
  await openChat("c1");
  check("opened again, it is", count(mock.take(), "POST /api/chats/c1/read") === 1);
  answers[`POST ${AT}/${ANNS}/unread`] = { status: 502, body: { error: "teams" } };
  await openMenu(ANNS);
  await pick("Mark as unread");
  mock.arrive("c1");
  await quiet();
  check("a mark as unread that failed lets the chat be read", count(mock.take(), "POST /api/chats/c1/read") >= 1);
  delete answers[`POST ${AT}/${ANNS}/unread`];
  answers[`POST ${AT}/m118/unread`] = { status: 502, body: { error: "teams" } };
  await openMenu(ANNS);
  await pick("Mark as unread");
  await openMenu("m118");
  await pick("Mark as unread");
  mock.arrive("c1");
  await quiet();
  check("a second mark that fails keeps the first", count(mock.take(), "POST /api/chats/c1/read") === 0);
  await openChat("c2");
  await openChat("c1");
  mock.take();
  const late = hold();
  answers[`POST ${AT}/m118/unread`] = late.held;
  await openMenu("m118");
  await pick("Mark as unread", 1);
  await openMenu(ANNS, 1);
  await pick("Mark as unread", 1);
  late.release({ status: 502, body: { error: "teams" } });
  mock.arrive("c1");
  await quiet();
  check("a first mark that fails late keeps a second that worked", count(mock.take(), "POST /api/chats/c1/read") === 0);
  delete answers[`POST ${AT}/m118/unread`];

  // Typing: shown from live updates, sent only for real keys, at most every 5 seconds.
  const typing = () => page.ev(() => {
    const line = document.querySelector(".message-actions-typing");
    return line.hidden ? "" : line.textContent;
  });
  mock.tell({ type: "typing", data: { chat: "c1", id: "u1", name: "Ann Other", active: true } });
  await quiet();
  const shown = await typing();
  mock.tell({ type: "typing", data: { chat: "c1", id: "u1", name: "Ann Other", active: false } });
  await quiet();
  check("who types shows, and goes", shown === "Ann Other is typing..." && (await typing()) === "", shown);
  mock.take();
  await type("not typed by a person");
  await page.ev(() => document.querySelector(".composer-input").focus());
  for (const key of ["a", "b", "c"]) await page.send("Input.insertText", { text: key });
  await quiet();
  check("typing is sent once for real keys", count(mock.take(), "POST /api/chats/c1/typing") === 1);

  // A phone has no bar: a long press opens the menu, with Copy text.
  await page.size(390, 844, true);
  await quiet();
  await page.ev(`(() => {
    const bubble = ${row(ANNS)}.querySelector(".bubble");
    const box = bubble.getBoundingClientRect();
    bubble.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, pointerType: "touch", clientX: box.left + 5, clientY: box.top + 5 }));
  })()`);
  await page.ev(() => new Promise((resolve) => setTimeout(resolve, 700)));
  await quiet();
  const phone = await items();
  check("a long press on a phone opens the menu", phone.includes("Copy text") && phone.includes("Reply"), phone);
  // The menu opens under the finger: the click of lifting it there is no choice in the menu.
  mock.take();
  const reply = () => [...document.querySelectorAll(".menu .menu-item")].find((line) => line.textContent === "Reply");
  await page.ev(`(() => {
    window.dispatchEvent(new PointerEvent("pointerup", { pointerType: "touch" }));
    (${reply})().click();
  })()`);
  await quiet();
  const stays = await page.ev(() => document.querySelector("dialog[open] .menu") !== null);
  check("lifting the finger after a long press picks nothing in the menu", stays && mock.take().length === 0);
  await page.ev(() => new Promise((resolve) => setTimeout(resolve, 500)));
  await page.ev(`(${reply})().click()`);
  await quiet();
  check("a tap on the menu after that picks", await page.ev(() => document.querySelector("dialog[open] .menu") === null));
  await page.ev(() => document.querySelector("dialog[open]")?.close());
  await page.size(1440, 900);
}
