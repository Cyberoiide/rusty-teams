// The message box: what a send that works, fails or stays unclear does to the text.
import { chat } from "../mock.mjs";

const SEND = "/api/chats/c1/messages";
const MAYBE = "This may have been sent. Check the chat before sending again.";
const UNCLEAR = {
  "maybe sent": () => ({ status: 504, body: { error: "maybe sent" } }),
  "no answer": () => ({ drop: true }),
  "unknown code": () => ({ status: 500, body: { error: "store" } }),
};

export default async function ({ mock, page, check, quiet, hold, start, openChat, atBottom, count }) {
  const type = (typed) =>
    page.ev((value) => {
      const input = document.querySelector(".composer-input");
      input.value = value;
      input.dispatchEvent(new Event("input"));
    }, typed);
  const enter = (shiftKey = false) =>
    page.ev((shift) => {
      const event = new KeyboardEvent("keydown", { key: "Enter", shiftKey: shift, bubbles: true });
      document.querySelector(".composer-input").dispatchEvent(event);
    }, shiftKey);
  const box = () => page.ev(() => document.querySelector(".composer-input").value);
  const problem = () =>
    page.ev(() => {
      const line = document.querySelector(".composer-problem");
      return line.hidden ? "" : line.textContent;
    });

  await start();
  await openChat("c1");
  mock.take();
  await type("hello");
  await enter(true);
  await quiet();
  check("Shift+Enter does not send", count(mock.take(), `POST ${SEND}`) === 0);
  await enter();
  await quiet();
  const sent = mock.take().filter(({ line }) => line === `POST ${SEND}`);
  check("Enter sends and clears the box", sent.length === 1 && sent[0].body.text === "hello" && (await box()) === "", sent);

  let slow = hold();
  let undo = mock.route("POST", SEND, () => slow.held);
  await type("first");
  await enter();
  check("the box clears at once", (await box()) === "");
  await type("second");
  slow.release();
  await quiet();
  check("text typed during a send stays", (await box()) === "second" && (await problem()) === "");
  undo();
  slow = hold();
  undo = mock.route("POST", SEND, () => slow.held);
  await enter();
  await type("third");
  slow.release({ status: 502, body: { error: "not sent" } });
  await quiet();
  const after = [await box(), await problem()];
  check("a failed send comes back before what was typed since", after.join("|") === "second\nthird|Not sent. Try again.", after);
  undo();

  undo = mock.route("POST", SEND, () => ({ status: 503, body: { error: "teams not signed in" } }));
  await type("out");
  await enter();
  await quiet();
  const out = [await box(), await problem()];
  check("Teams signed out: not sent", out.join("|") === "out|Not sent: Teams is not signed in.", out);
  undo();

  for (const [name, answer] of Object.entries(UNCLEAR)) {
    undo = mock.route("POST", SEND, answer);
    await type("unclear");
    mock.take();
    await enter();
    await quiet();
    undo();
    const calls = mock.take();
    // A browser may repeat a request whose connection broke: the id tells the server.
    const ids = new Set(calls.filter(({ line }) => line === `POST ${SEND}`).map(({ body }) => body.id));
    const warned = (await box()) === "" && (await problem()).startsWith(MAYBE);
    check(`${name}: warned and synced`, warned && count(calls, "POST /api/chats/c1/sync") === 1, calls);
    check(`${name}: one send id`, ids.size === 1 && /^[0-9a-f]{32}$/.test([...ids][0]), [...ids]);
    check(`${name}: the warning hides no message`, await atBottom());
    await page.ev(() => document.querySelector(".composer-problem button").click());
    check(`${name}: the text can be put back`, (await box()) === "unclear" && (await problem()) === "");
  }

  // A new 1:1 that Teams keeps under another id (`rekeyed`): what the box holds moves with it.
  const rekeyed = async (from, to, held = 0) => {
    mock.tell({ type: "rekeyed", data: { from, to } });
    await page.until((wanted) => location.hash === wanted, `#/chat/${to}`);
    await quiet(held);
  };
  await type("a draft");
  await rekeyed("c1", "c2");
  check("a draft moves with the chat Teams gave another id", (await box()) === "a draft", await box());
  await type("");

  for (const [name, answer, expect] of [
    ["failed", { status: 502, body: { error: "not sent" } }, (said, text) => text === "lost" && said === "Not sent. Try again."],
    ["unsure", { status: 504, body: { error: "maybe sent" } }, (said, text) => text === "" && said.startsWith(MAYBE) && said.endsWith("Put the text back")],
  ]) {
    const from = name === "failed" ? "c3" : "c4";
    const to = name === "failed" ? "c5" : "c6";
    for (const id of [from, to]) mock.chats[id] = chat(id, `Chat ${id}`);
    await openChat(from);
    slow = hold();
    undo = mock.route("POST", `/api/chats/${from}/messages`, () => slow.held);
    await type("lost");
    await enter();
    await rekeyed(from, to, 1);
    slow.release(answer);
    await quiet();
    undo();
    const said = await problem();
    const text = await box();
    check(`a send ${name} after the chat got another id says so there`, expect(said, text), [said, text]);
  }
  await page.ev(() => document.querySelector(".composer-problem button").click());
  check("and its text can be put back there", (await box()) === "lost", await box());
  await type("");

  // The answer comes before the event, and the chat Teams moves to has a draft of its own: both
  // texts stay, the failed one first, as a failed send comes back. A mention of the kept draft
  // moves with its text.
  for (const id of ["c7", "c8"]) mock.chats[id] = chat(id, `Chat ${id}`);
  const undoPeople = mock.route("GET", "/api/chats/c8/mentions", () => ({ body: [{ kind: "user", id: "u9", name: "Zoe Example" }] }));
  await openChat("c8");
  await type("notes @zo");
  await page.until(() => document.querySelector(".composer-mentions .composer-suggest-row") !== null);
  await enter();
  await quiet();
  undoPeople();
  await openChat("c7");
  undo = mock.route("POST", "/api/chats/c7/messages", () => ({ status: 502, body: { error: "not sent" } }));
  await type("hi");
  await enter();
  await quiet();
  undo();
  await rekeyed("c7", "c8");
  const notify = () => page.ev(() => {
    const said = document.querySelector(".composer-notify");
    return said.hidden ? "" : said.textContent;
  });
  const joined = [await box(), await problem(), await notify()];
  check("a failed send moved onto a chat with a draft keeps both texts and its mention", joined.join("|") === "hi\nnotes @Zoe Example |Not sent. Try again.|Will notify: Zoe Example", joined);
  await type("");
}
