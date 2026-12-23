// What makes the core loop feel instant: chats shown before the server answers again, pages asked
// for ahead of a click, a sent message on the screen at once.

const NEWEST = (id) => `GET /api/chats/${id}/messages?limit=50`;
const SENT = "/api/chats/c1/messages";

export default async function ({ mock, page, check, quiet, hold, start, openChat, closeChat, bubbles, lastText, count }) {
  mock.chats.c3 = { ...mock.chats.c2, id: "c3", title: "Cleo Third" };
  mock.chats.c4 = { ...mock.chats.c2, id: "c4", title: "Dov Fourth" };
  await start();
  const warmed = mock.take();
  check(
    "the first three chats of the list are fetched ahead, once each",
    ["c1", "c2", "c3"].every((id) => count(warmed, NEWEST(id)) === 1) && count(warmed, NEWEST("c4")) === 0,
    warmed,
  );

  // Held: the server has not answered this open yet.
  const held = hold();
  const back = mock.route("GET", /^\/api\/chats\/c1\/messages$/, () => held.held);
  await openChat("c1", 1);
  check("a chat fetched ahead shows before the server answers again", (await bubbles()) > 0);
  held.release(undefined);
  back();
  await quiet();
  check("then shows the server's answer", (await lastText()).startsWith("message 119"));

  mock.take();
  await page.ev(() => {
    const row = document.querySelector('.chat-row[href="#/chat/c4"]');
    row.dispatchEvent(new PointerEvent("pointerover", { bubbles: true }));
    row.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
  });
  await quiet();
  const hovered = mock.take();
  check("a pointer on a row fetches its chat ahead, once", count(hovered, NEWEST("c4")) === 1, hovered);
  const later = hold();
  const undo = mock.route("GET", /^\/api\/chats\/c4\/messages$/, () => later.held);
  await openChat("c4", 1);
  check("and the chat then opens without waiting", (await bubbles()) > 0);
  later.release(undefined);
  undo();
  await quiet();

  await openChat("c1");
  const type = (text) =>
    page.ev((value) => {
      const input = document.querySelector(".composer-input");
      input.value = value;
      input.dispatchEvent(new Event("input"));
      document.querySelector(".composer-send").click();
    }, text);
  const sending = () => page.ev(() => [...document.querySelectorAll(".bubble.sending")].map((node) => node.textContent));

  const answer = hold();
  const stop = mock.route("POST", SENT, () => answer.held);
  await type("on its way");
  await quiet(1);
  const shown = await sending();
  check("a sent message shows at once, marked as sending", shown.length === 1 && shown[0].includes("on its way"), shown);
  check("it has no menu or hover bar yet", !(await page.ev(() => document.querySelector(".bubble.sending .message-tools"))));
  answer.release(undefined);
  stop();
  await quiet();
  const mine = await page.ev(() => [...document.querySelectorAll(".bubble")].filter((node) => node.textContent.includes("on its way")).length);
  check("once sent it shows once, as the server has it", mine === 1 && (await sending()).length === 0, mine);

  const slow = hold();
  const stopSlow = mock.route("POST", SENT, () => slow.held);
  await type("sent while away");
  await quiet(1);
  await openChat("c2", 1);
  const elsewhere = await sending();
  slow.release(undefined);
  stopSlow();
  await quiet();
  await openChat("c1");
  const once = await page.ev(() => [...document.querySelectorAll(".bubble")].filter((node) => node.textContent.includes("sent while away")).length);
  check("a send goes on while another chat is open, and shows once", elsewhere.length === 0 && once === 1 && (await sending()).length === 0, [elsewhere, once]);

  const refuse = mock.route("POST", SENT, () => ({ status: 502, body: { error: "not sent" } }));
  await type("goes nowhere");
  await quiet();
  refuse();
  const box = await page.ev(() => document.querySelector(".composer-input").value);
  check("a send that fails leaves no bubble, and the text in the box", (await sending()).length === 0 && box === "goes nowhere", box);

  await closeChat();
}
