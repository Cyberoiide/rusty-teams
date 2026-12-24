// What makes the core loop feel instant: chats shown before the server answers again, pages asked
// for ahead of a click, a sent message on the screen at once.

const NEWEST = (id) => `GET /api/chats/${id}/messages?limit=50`;
const SENT = "/api/chats/c1/messages";
const text = (v) => [{ t: "text", v }];

export default async function ({ mock, page, check, quiet, hold, start, openChat, closeChat, bubbles, lastText, count }) {
  mock.chats.c3 = { ...mock.chats.c2, id: "c3", title: "Cleo Third" };
  mock.chats.c4 = { ...mock.chats.c2, id: "c4", title: "Dov Fourth" };
  mock.chats.c5 = { ...mock.chats.c2, id: "c5", title: "Eve Fifth" };
  mock.chats.c6 = { ...mock.chats.c2, id: "c6", title: "Fay Sixth" };
  mock.chats.c7 = { ...mock.chats.c2, id: "c7", title: "Gus Seventh" };
  mock.chats.c8 = { ...mock.chats.c2, id: "c8", title: "Hal Eighth", messages: [...mock.chats.c2.messages] };
  mock.chats.c9 = { ...mock.chats.c2, id: "c9", title: "Ivy Ninth" };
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
    row.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerType: "mouse" }));
    row.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, pointerType: "mouse" }));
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

  // A pointer passing over rows asks for nothing; one that rests on a row does.
  mock.take();
  const over = (id) =>
    page.ev((id) => document.querySelector(`.chat-row[href="#/chat/${id}"]`).dispatchEvent(new PointerEvent("pointerover", { bubbles: true })), id);
  await over("c5");
  await over("c1");
  await quiet();
  const passed = mock.take();
  check("a pointer passing over a row does not fetch it", count(passed, NEWEST("c5")) === 0, passed);
  await over("c5");
  await page.ev(() => new Promise((resolve) => setTimeout(resolve, 200)));
  await quiet();
  const rested = mock.take();
  check("a pointer resting on a row fetches it once", count(rested, NEWEST("c5")) === 1, rested);

  // A finger starting a scroll, or a pointer leaving the list before it rests, asks for nothing.
  await page.ev(() => {
    const row = document.querySelector('.chat-row[href="#/chat/c7"]');
    row.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, pointerType: "touch" }));
    // A finger that starts a scroll: the browser takes the pointer back.
    row.dispatchEvent(new PointerEvent("pointercancel", { bubbles: true, pointerType: "touch" }));
    row.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerType: "mouse" }));
    document.querySelector(".sidebar").dispatchEvent(new PointerEvent("pointerleave", { pointerType: "mouse" }));
  });
  await page.ev(() => new Promise((resolve) => setTimeout(resolve, 200)));
  await quiet();
  const left = mock.take();
  check("a finger on a row or a pointer that leaves fetches nothing", count(left, NEWEST("c7")) === 0, left);

  // A fetch ahead that fails does not make the open fail: the open asks again.
  const failing = hold();
  const stopFailing = mock.route("GET", /^\/api\/chats\/c6\/messages$/, () => failing.held);
  await page.ev(() =>
    document.querySelector('.chat-row[href="#/chat/c6"]').dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, pointerType: "mouse" })),
  );
  await openChat("c6", 1);
  stopFailing();
  failing.release({ status: 502, body: { error: "no" } });
  await quiet();
  const problem = await page.ev(() => !!document.querySelector(".timeline-problem"));
  check("a failed fetch ahead still opens the chat", !problem && (await bubbles()) > 0, problem);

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

  // A live update brings the message before the send is answered: it shows once all along, also
  // when the server's spans differ from the typed text (lines, mentions, bold).
  const late = hold();
  const stopLate = mock.route("POST", SENT, () => late.held);
  await type("here before\nits answer");
  await quiet(1);
  const lines = [{ t: "text", v: "here before" }, { t: "br" }, { t: "text", v: "its answer" }];
  mock.arrive("c1", 1, { own: true, sender_id: "me", sender_name: "Dana Demo", spans: lines });
  await quiet(1);
  const early = await page.ev(() => [...document.querySelectorAll(".bubble")].filter((node) => node.textContent.includes("its answer")).length);
  stopLate();
  late.release({ status: 201, body: { id: mock.chats.c1.messages.at(-1).id } });
  await quiet();
  const after = await page.ev(() => [...document.querySelectorAll(".bubble")].filter((node) => node.textContent.includes("its answer")).length);
  check("a message a live update brings before the send's answer shows once", early === 1 && after === 1, [early, after]);

  // An older page loaded during a send has own messages too: the bubble stays.
  const slowSend = hold();
  const stopSlowSend = mock.route("POST", SENT, () => slowSend.held);
  await type("while scrolling up");
  await quiet(1);
  mock.take();
  await page.ev(() => {
    const timeline = document.querySelector(".timeline");
    timeline.scrollTop = 0;
    timeline.dispatchEvent(new Event("scroll"));
  });
  await quiet(1);
  const scrolledUp = mock.take().some(({ line }) => line.includes("/api/chats/c1/messages?limit=50&before="));
  const stillSending = await sending();
  stopSlowSend();
  slowSend.release(undefined);
  await quiet();
  check(
    "an older page loaded during a send leaves its bubble showing",
    scrolledUp && stillSending.length === 1 && stillSending[0].includes("while scrolling up"),
    [scrolledUp, stillSending],
  );

  // A send made before the chat's first page came: that page's own messages are not this one.
  const firstPage = hold();
  const stopFirstPage = mock.route("GET", /^\/api\/chats\/c8\/messages$/, () => firstPage.held);
  const answerC8 = hold();
  const stopAnswerC8 = mock.route("POST", "/api/chats/c8/messages", () => answerC8.held);
  await openChat("c8", 1);
  await type("before the first page");
  await quiet(2);
  stopFirstPage();
  firstPage.release(undefined);
  await quiet(1);
  const beforeFirst = await sending();
  stopAnswerC8();
  answerC8.release(undefined);
  await quiet();
  check(
    "a send made before the first page keeps its bubble when the page comes",
    beforeFirst.length === 1 && beforeFirst[0].includes("before the first page"),
    beforeFirst,
  );
  await openChat("c1");

  // Scrolled up in one chat, a chat never fetched still opens at its newest message.
  await openChat("c1");
  await page.ev(() => {
    const timeline = document.querySelector(".timeline");
    timeline.scrollTop = 0;
    timeline.dispatchEvent(new Event("scroll"));
  });
  await quiet();
  const slowOpen = hold();
  const stopSlowOpen = mock.route("GET", /^\/api\/chats\/c9\/messages$/, () => slowOpen.held);
  await openChat("c9", 1);
  stopSlowOpen();
  slowOpen.release(undefined);
  await quiet();
  const atEnd = await page.ev(() => {
    const timeline = document.querySelector(".timeline");
    return timeline.scrollHeight - timeline.scrollTop - timeline.clientHeight < 40;
  });
  check("after scrolling up in one chat, a chat never fetched opens at its newest message", atEnd);
  await openChat("c1");

  // A send starts while the one before is answered and not shown yet: that one coming in does not
  // hide the new one, still on its way.
  const nextId = `m${mock.chats.c1.messages.length}`;
  const stopFirst = mock.route("POST", SENT, () => ({ status: 201, body: { id: nextId } }));
  await type("first of two");
  await quiet();
  stopFirst();
  const secondAnswer = hold();
  const stopSecond = mock.route("POST", SENT, () => secondAnswer.held);
  await type("second of two");
  await quiet(1);
  mock.arrive("c1", 1, { own: true, sender_id: "me", sender_name: "Dana Demo", spans: text("first of two") });
  await quiet(1);
  const pending = await sending();
  stopSecond();
  secondAnswer.release(undefined);
  await quiet();
  const second = await page.ev(() => [...document.querySelectorAll(".bubble")].filter((node) => node.textContent.includes("second of two")).length);
  check(
    "the message before coming in leaves the next send showing, then each shows once",
    pending.length === 1 && pending[0].includes("second of two") && second === 1 && (await sending()).length === 0,
    [pending, second],
  );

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
