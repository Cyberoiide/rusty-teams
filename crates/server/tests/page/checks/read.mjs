// A chat is marked read only once a sync says that nothing is missing.
import { sleep } from "../browser.mjs";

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

  // A login that expires is a refused sync, not an answered one.
  await closeChat();
  await openChat("c2");
  undo = syncAnswers(() => ({ status: 503, body: { error: "teams not signed in" } }));
  await openChat("c1");
  undo();
  mock.take();
  mock.tell({ type: "changed", chat: null });
  await quiet();
  taken = lines();
  check("once an expired login is renewed: synced, and the notice goes", said(taken).startsWith("sync") && (await noNotice()), taken);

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

  // A refresh asked for before a sync answers after it: what it shows is older than the sync.
  c1.at = null;
  let first = true;
  const { held: late, release: answer } = hold();
  undo = mock.route("GET", "/api/chats/c1/messages", async ({ url }) => {
    if (!first || url.searchParams.has("before")) return;
    first = false;
    const limit = Number(url.searchParams.get("limit"));
    const page = { messages: c1.messages.slice(-limit), more: true };
    await late;
    return { body: page };
  });
  mock.tell({ type: "changed", chat: "c1" });
  await quiet(1);
  mock.miss("c1");
  // Later than every list time so far.
  c1.missed[0].at = new Date(Date.parse(c1.messages.at(-1).at) + 10 * 60000).toISOString();
  c1.unread = true;
  mock.tell({ type: "changed", chat: null });
  await quiet(1);
  // Coming back to the page syncs, which stores the missed message.
  await sleep(1100);
  await page.ev(() => document.dispatchEvent(new Event("visibilitychange")));
  await quiet(1);
  mock.take();
  answer();
  await quiet();
  undo();
  taken = lines().filter((line) => line === READ || line.startsWith("GET /api/chats/c1/messages"));
  check("a refresh older than a sync does not mark read what it does not show", taken[0] !== READ && taken.includes(READ), taken);
}
