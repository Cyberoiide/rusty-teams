// Live updates, and coming back to a page the phone had stopped.
import { sleep } from "../browser.mjs";

export default async function ({ mock, page, check, quiet, start, openChat, count }) {
  const fetches = (calls) => calls.filter(({ line }) => line.startsWith("GET /api/chats/c1/messages")).length;
  // `visibilitychange` and `pageshow` both come, and count once a second.
  const resume = async () => {
    await sleep(1100);
    mock.take();
    await page.ev(() => {
      document.dispatchEvent(new Event("visibilitychange"));
      window.dispatchEvent(new PageTransitionEvent("pageshow", { persisted: true }));
    });
    await quiet();
    return mock.take();
  };

  await start();
  await openChat("c1");
  mock.take();
  mock.arrive("c1");
  await quiet();
  let calls = mock.take();
  check("a burst is one chat fetch and one list fetch", fetches(calls) === 1 && count(calls, "GET /api/sidebar") === 1, calls);

  calls = await resume();
  const once = ["GET /api/status", "GET /api/sidebar", "POST /api/chats/c1/sync"].every((line) => count(calls, line) === 1);
  check("coming back fetches status, list and chat once, and syncs", once && fetches(calls) > 0, calls);
  check("a live connection is kept", count(calls, "SOCKET") === 0, calls);
  await page.ev(() => {
    const now = Date.now;
    Date.now = () => now() + 55000;
  });
  calls = await resume();
  check("a silent one is replaced", count(calls, "SOCKET") === 1, calls);
  mock.arrive("c1");
  await quiet();
  check("the new one works", fetches(mock.take()) > 0);

  await page.ev(() => void (window.face = document.querySelector(".others .avatar")));
  mock.tell({ type: "photos" });
  await quiet();
  calls = mock.take();
  // With a new query: the browser may keep the 404 of the last time.
  const asked = calls.some(({ line }) => line.startsWith("GET /api/avatars/u1?v="));
  check("new photos are asked for, and only they", asked && calls.every(({ line }) => line.includes("/api/avatars/")), calls);
  check("the faces in the chat are drawn again", !(await page.ev(() => face.isConnected)));
}
