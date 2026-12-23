// The messages of the open chat: loading, paging, scrolling, and rows that keep their node.
import { text } from "../mock.mjs";

const RICH = [
  ...text("see "),
  { t: "link", href: "https://example.com/x", c: text("ok link") },
  ...text(" and "),
  { t: "link", href: "javascript:alert(1)", c: text("bad link") },
  { t: "emoji", name: "partyparrot", src: "https://example.com/y.png" },
];
const REACTIONS = [
  { emoji: "\u{1F44D}", label: null, count: 2, mine: true, supported: true },
  { emoji: "party-cat;0-demo-d1-0123", label: "party-cat", count: 1, mine: false, supported: false },
];

export default async function (checks) {
  const { mock, page, check, quiet, hold, start, openChat, closeChat, scrollTo, bubbles, lastText, atBottom, count } = checks;
  const { messages } = mock.chats.c1;
  Object.assign(messages.at(-1), { spans: RICH, reactions: REACTIONS });
  const scrolled = () => page.ev(() => document.querySelector(".timeline").scrollTop);
  await start();
  await openChat("c1");
  check("a chat opens with its newest 50 messages", (await bubbles()) === 50);
  check("it starts at the bottom", await atBottom());
  const links = await page.ev(() => [...document.querySelectorAll(".body a")].map((a) => [a.href, a.target, a.rel].join(" ")));
  check("a safe link opens in a new tab", links.join() === "https://example.com/x _blank noopener noreferrer", links);
  check("an unsafe link is text, an emoji without art its code", (await lastText()).includes("bad link:partyparrot:"));
  const pills = await page.ev(() => [...document.querySelectorAll(".reaction")].map((pill) => [pill.textContent, pill.disabled]));
  check("a custom emoji reaction shows its name, disabled", JSON.stringify(pills) === '[["\u{1F44D}2",false],["party-cat1",true]]', pills);

  // The second row: the first one loses its day line once older messages are above it.
  const second = () => page.ev(() => {
    window.second ??= document.querySelectorAll(".msg-row")[1];
    return window.second.getBoundingClientRect().top;
  });
  await scrollTo(0);
  const place = await second();
  await page.until(() => document.querySelectorAll(".bubble").length === 100);
  await quiet();
  check("the top loads older messages", (await bubbles()) === 100);
  check("what was on the screen stays there", Math.abs((await second()) - place) < 1, [place, await second()]);

  // A row in the middle, with its text selected.
  await page.ev(() => {
    window.row = document.querySelectorAll(".msg-row")[40];
    row.scrollIntoView({ block: "center" });
    getSelection().selectAllChildren(row.querySelector(".body"));
    window.selected = String(getSelection());
  });
  await quiet();
  const kept = () => page.ev(() => row.isConnected && selected.length > 0 && String(getSelection()) === selected);
  const before = await scrolled();
  mock.take();
  mock.tell({ type: "changed", chat: null });
  await quiet();
  const fetched = mock.take().some(({ line }) => line.startsWith("GET /api/chats/c1/messages"));
  check("a refresh keeps the row and its selection", fetched && (await kept()));
  mock.arrive("c1");
  await quiet();
  check("a new message is added", (await bubbles()) === 101);
  check("it keeps the row and its selection", await kept());
  check("it does not scroll", (await scrolled()) === before, [before, await scrolled()]);
  await scrollTo(0);
  await page.until(() => document.querySelectorAll(".bubble").length === 121);
  await quiet();
  check("older messages keep the row and its selection", (await bubbles()) === 121 && (await kept()));

  await scrollTo(1e6);
  await page.ev(() => void (window.last = [...document.querySelectorAll(".msg-row")].at(-1)));
  Object.assign(messages.at(-1), { spans: text("edited text"), edited: true });
  mock.tell({ type: "changed", chat: "c1" });
  await quiet();
  check("an edit shows, in a new row", (await lastText()).startsWith("edited text") && !(await page.ev(() => last.isConnected)));
  check("the other rows are the same", await kept());
  mock.arrive("c1", 2);
  await quiet();
  check("at the bottom it stays at the bottom", (await bubbles()) === 123 && (await atBottom()));
  const order = await page.ev(() => [...document.querySelectorAll(".body")].slice(-3).map((body) => body.firstChild.data));
  check("the rows are in order", order.join() === "edited text,message 121,message 122", order);

  // The older page of c1 is still on its way when c2 opens, and one page does not fill the window.
  const { held, release } = hold();
  const undo = mock.route("GET", "/api/chats/c1/messages", async ({ url }) => {
    if (url.searchParams.has("before")) await held;
  });
  await closeChat();
  await openChat("c1");
  await scrollTo(0);
  await page.size(1440, 6000);
  await openChat("c2", 1);
  const texts = await page.ev(() => [...document.querySelectorAll(".body")].map((body) => body.textContent));
  check("a chat opened while another loads pages back", texts.length === 120 && texts.every((t) => t.startsWith("other")), texts.length);
  release();
  undo();
  await page.size(1440, 900);

  await closeChat();
  const works = mock.route("GET", "/api/chats/c1/messages", () => ({ status: 500, body: { error: "store" } }));
  await openChat("c1");
  const problem = await page.ev(() => document.querySelector(".timeline-problem")?.textContent);
  check("a failed first load offers Try again", problem === "Could not load the messages. Try again", problem);
  works();
  mock.take();
  await page.ev(() => document.querySelector(".timeline-problem button").click());
  await quiet();
  const synced = count(mock.take(), "POST /api/chats/c1/sync");
  const clean = await page.ev(() => document.querySelector(".timeline-problem") === null);
  check("Try again loads and syncs the chat", synced === 1 && (await bubbles()) === 50 && clean, synced);
}
