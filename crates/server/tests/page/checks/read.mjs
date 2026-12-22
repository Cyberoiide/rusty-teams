// A chat is marked read only once a sync says that nothing is missing.

const SYNC = "POST /api/chats/c1/sync";
const READ = "POST /api/chats/c1/read";

export default async function (checks) {
  const { mock, page, check, quiet, hold, start, openChat, closeChat, bubbles, lastText, atBottom } = checks;
  const lines = () => mock.take().map((call) => call.line);
  const said = (taken) => taken.filter((line) => line === SYNC || line === READ).map((line) => line.split("/").at(-1)).join();
  const syncAnswers = (answer) => mock.route("POST", "/api/chats/c1/sync", answer);
  const noNotice = () => page.ev(() => document.querySelector(".chat-notice").hidden);
  const { c1 } = mock.chats;

  await start();
  mock.miss("c1");
  mock.take();
  await openChat("c1");
  let taken = lines();
  check("opening shows the store, syncs, then marks read", said(taken) === "sync,read" && taken[0].startsWith("GET"), taken);
  check("the missed message is shown", (await lastText()).startsWith("message 120") && (await bubbles()) === 51);
  check("the list shows it read", await page.ev(() => !document.querySelector(".chat-row.selected").classList.contains("unread")));

  await closeChat();
  let undo = syncAnswers(() => ({ status: 502, body: { error: "teams" } }));
  mock.arrive("c1");
  await quiet();
  mock.take();
  await openChat("c1");
  mock.arrive("c1");
  await quiet();
  taken = lines();
  check("a failed sync does not mark read", said(taken).startsWith("sync") && !taken.includes(READ), taken);
  check("it says so, and the stored messages stay", !(await noNotice()) && (await bubbles()) >= 50);
  check("the notice hides no message", await atBottom());
  undo();
  await page.ev(() => document.querySelector(".chat-notice button").click());
  await quiet();
  check("Try again syncs and marks read", said(lines()) === "sync,read" && (await noNotice()));

  await closeChat();
  undo = syncAnswers(() => ({ body: { synced: false } }));
  mock.arrive("c1");
  await quiet();
  mock.take();
  await openChat("c1");
  taken = lines();
  check("without Teams: not marked read, no notice", said(taken) === "sync" && (await noNotice()), taken);
  undo();
  mock.arrive("c1");
  await quiet();
  taken = lines();
  check("once Teams is there: synced and read", said(taken) === "sync,read", taken);

  mock.miss("c1");
  mock.tell({ type: "changed", chat: null });
  await quiet();
  taken = lines();
  check("a message only the list knows is synced, then read", said(taken) === "sync,read", taken);

  // The list hears of something newer while a sync is under way: that sync may not have it.
  await closeChat();
  c1.unread = true;
  const { held, release } = hold();
  undo = syncAnswers(async () => void (await held));
  await openChat("c1", 1);
  c1.at = new Date(Date.parse(c1.messages.at(-1).at) + 60000).toISOString();
  mock.tell({ type: "changed", chat: null });
  await quiet(1);
  mock.take();
  release();
  await quiet();
  undo();
  taken = lines();
  check("a sync older than the list's time does not mark read, the next one does", said(taken) === "sync,read", taken);
  check("a time of something never shown does not keep the chat unread", !c1.unread);

  // The same for an open chat whose newest message was marked read before.
  c1.at = new Date(Date.parse(c1.at) + 60000).toISOString();
  c1.unread = true;
  mock.tell({ type: "changed", chat: "c1" });
  await quiet();
  taken = lines();
  check("nor in a chat that is open and read", said(taken) === "sync,read" && !c1.unread, taken);
  mock.tell({ type: "changed", chat: "c1" });
  await quiet();
  taken = lines();
  check("it is marked read once", !taken.includes(READ), taken);
}
