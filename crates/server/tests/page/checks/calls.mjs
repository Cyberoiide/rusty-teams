// Calls (features/calls): the history reads only, names stay text, and every button opens Teams
// through a link the user taps, for Teams hosts only. Nothing calls anyone by itself.
import { chat } from "../mock.mjs";

const CALL = "https://teams.microsoft.com/l/call/0/0?users=ann%40example.com";
const JOIN = "https://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0?context=%7b%7d";
const HOSTILE = "<img src=x onerror=window.pwned=1>";
const ARMED_MS = 450;

const call = (id, more) => ({
  id, started: new Date().toISOString(), missed: false, meeting: false, incoming: true,
  title: "Ann Other", subline: "Incoming · 4m 12s", user_id: "u1", chat: "c1", ...more,
});

export default async function ({ mock, page, check, quiet, hold, start, openChat }) {
  mock.chats.c3 = chat("c3", "Project group", undefined, {
    kind: "group",
    members: [{ id: "u1", name: "Ann Other" }, { id: "u2", name: "Ben Sample" }, { id: "u3", name: "Cy Person" }],
  });
  mock.chats.c4 = chat("c4", "Weekly sync", undefined, { kind: "meeting", members: [{ id: "u1", name: "Ann Other" }] });
  const calls = [
    call("a", { missed: true, subline: "Missed call" }),
    call("b", { incoming: false, subline: "Outgoing" }),
    call("c", { title: HOSTILE, user_id: null, chat: null, subline: HOSTILE }),
    call("d", { meeting: true, title: "Weekly sync", user_id: null, chat: "c4", subline: "Meeting · 38m" }),
  ];
  mock.route("GET", "/api/calls", () => ({ body: { calls } }));
  const links = {
    c1: { people: 1, names: ["Ann Other"], audio: CALL, video: `${CALL}&withVideo=true` },
    c3: { people: 3, names: ["Ann Other", "Ben Sample", "Cy Person"], audio: `${CALL},ben%40example.com,cy%40example.com` },
    c4: { join: JOIN },
  };
  mock.route("GET", /^\/api\/chats\/([^/]+)\/call-links$/, ({ params }) => ({ body: links[params[0]] }));
  let resolve = () => ({ body: { url: JOIN } });
  mock.route("POST", "/api/meetings/resolve", (call) => resolve(call));
  let meet = () => ({ body: { url: JOIN } });
  mock.route("POST", "/api/meetings/now", (call) => meet(call));

  const wait = (ms) => page.ev((time) => new Promise((done) => setTimeout(done, time)), ms);
  const lines = () => mock.take().filter(({ line }) => line !== "SOCKET");
  const writes = () => lines().filter(({ line }) => !/^(GET|HEAD) /.test(line));
  const texts = (selector) => page.ev((to) => [...document.querySelectorAll(to)].map((node) => node.textContent), selector);
  const click = (selector, label = "") =>
    page.ev(([to, said]) => {
      const node = [...document.querySelectorAll(to)].find((one) => (one.textContent + (one.getAttribute("aria-label") || "")).includes(said));
      if (!node) throw new Error(`no ${to} with ${said}`);
      node.click();
    }, [selector, label]);
  const dialogText = () => page.ev(() => document.querySelector("dialog[open] .dialog-body")?.textContent || "");
  const openLink = () =>
    page.ev(() => {
      const link = document.querySelector("dialog[open] a.calls-open");
      return link && { href: link.getAttribute("href"), label: link.textContent, target: link.target, rel: link.rel };
    });
  const close = () => page.ev(() => document.querySelectorAll("dialog[open]").forEach((node) => node.close()));
  const type = async (selector, value) => {
    await page.ev(([to, text]) => {
      const input = document.querySelector(to);
      input.value = text;
      input.dispatchEvent(new Event("input", { bubbles: true }));
    }, [selector, value]);
    await wait(400);
    await quiet();
  };

  await start();
  // A link the page follows by itself would land here.
  await page.ev(() => {
    window.opened = 0;
    window.open = () => void (window.opened += 1);
  });
  lines();
  await page.ev(() => void (location.hash = "#/calls"));
  await quiet();
  const rows = await page.ev(() => [...document.querySelectorAll(".calls-row")].map((row) => [row.classList.contains("missed"), row.querySelector(".calls-name").textContent]));
  check("the Calls view lists the history, missed calls marked", rows.length === 4 && rows[0][0] && !rows[1][0], rows);
  check("a name from someone else stays text", rows[2][1] === HOSTILE && (await page.ev(() => !window.pwned && !document.querySelector(".calls-row img"))));
  check("opening the history only reads", writes().length === 0);
  await click(".calls-filter", "Missed");
  check("the Missed filter shows only missed calls", (await texts(".calls-row .calls-name")).join() === "Ann Other");
  await click(".calls-filter", "Outgoing");
  check("Outgoing shows only outgoing calls", (await texts(".calls-row .calls-subline")).join() === "Outgoing");
  await click(".calls-filter", "All");

  // Call back from the history asks first, through the chat's links.
  await click(".calls-row-action", "Call back");
  await quiet();
  const back = await openLink();
  check("Call back names the person and opens Teams' call screen in a new tab", (await dialogText()).includes("Opens Teams to call Ann Other.") && back?.href === CALL && back.target === "_blank" && back.rel === "noopener noreferrer", back);
  await close();

  // Header buttons of a chat.
  await openChat("c1");
  const actions = await page.ev(() => [...document.querySelectorAll(".header-action")].map((node) => node.getAttribute("aria-label")));
  check("a 1:1 chat has Video call and Audio call", actions.includes("Video call") && actions.includes("Audio call") && !actions.includes("Join meeting"), actions);
  lines();
  // A tap at once lands on the link that just came: it does nothing.
  const { held, release } = hold();
  const stop = mock.route("GET", "/api/chats/c1/call-links", () => held);
  await click(".header-action", "Video call");
  const tapped = page.ev(async () => {
    let link = null;
    while (!(link = document.querySelector("dialog[open] a.calls-open"))) await new Promise((done) => setTimeout(done, 2));
    const event = new MouseEvent("click", { cancelable: true, bubbles: true });
    link.dispatchEvent(event);
    return event.defaultPrevented;
  });
  release({ body: links.c1 });
  check("the link does nothing in its first moment", await tapped);
  stop();
  await quiet();
  const video = await openLink();
  check("Video call opens Teams with the camera on", video?.href === `${CALL}&withVideo=true` && video.label === "Video call in Teams", video);
  check("nothing was opened or written by itself", (await page.ev(() => window.opened)) === 0 && writes().length === 0);
  await close();

  await openChat("c3");
  await click(".header-action", "Audio call");
  await quiet();
  const group = await openLink();
  check("a group call says how many people it calls, and names them", (await dialogText()).includes("This calls 3 people: Ann Other, Ben Sample, Cy Person.") && group?.label === "Call 3 people", [await dialogText(), group]);
  await close();
  links.c3 = { people: 3, names: ["Ann Other", "Ben Sample", "Cy Person"], audio: "https://evil.example/l/call/0/0?users=x" };
  await click(".header-action", "Audio call");
  await quiet();
  check("a link to another host is never offered", (await openLink()) === null && (await dialogText()).includes("only from Teams"), await dialogText());
  await close();
  links.c3 = { people: 30, names: [], too_many: true };
  await click(".header-action", "Audio call");
  await quiet();
  check("too many people: no call, a meeting instead", (await openLink()) === null && (await dialogText()).includes("at most 20 people"));
  await close();

  await openChat("c4");
  const meeting = await page.ev(() => [...document.querySelectorAll(".header-action")].map((node) => node.getAttribute("aria-label")));
  check("a meeting chat has Join instead of calls", meeting.includes("Join meeting") && !meeting.includes("Audio call"), meeting);
  await click(".header-action", "Join meeting");
  await quiet();
  check("Join opens the meeting in Teams", (await openLink())?.href === JOIN);
  await close();
  for (const bad of ["http://teams.microsoft.com/meet/1", "https://teams.microsoft.com:8443/meet/1", "https://a@teams.microsoft.com/meet/1", "javascript:alert(1)"]) {
    links.c4 = { join: bad };
    await click(".header-action", "Join meeting");
    await quiet();
    check(`a join link like ${bad} is not opened`, (await openLink()) === null);
    await close();
  }

  // Join with an ID: parsed by the server, nothing fetched.
  await page.ev(() => void (location.hash = "#/calls"));
  await quiet();
  lines();
  await click(".calls-button", "Join with an ID");
  check("the join link waits for a meeting", (await openLink())?.href === null);
  resolve = () => ({ status: 400, body: { error: "host" } });
  await type("dialog[open] .calls-input", "https://evil.example/meet/1");
  const refused = await page.ev(() => document.querySelector(".calls-said").textContent);
  check("a link elsewhere is refused with a clear line", refused.includes("goes somewhere else") && (await openLink())?.href === null, refused);
  const asked = lines().filter(({ line }) => line === "POST /api/meetings/resolve");
  check("the pasted text goes to the server's parser only", asked.length === 1 && asked[0].body.text === "https://evil.example/meet/1", asked);
  resolve = () => ({ body: { url: "https://evil.example/meet/1" } });
  await type("dialog[open] .calls-input", "234 567 890 123");
  check("an answer naming another host is not opened either", (await openLink())?.href === null);
  resolve = () => ({ body: { url: JOIN } });
  await type("dialog[open] .calls-input", "234 567 890 123");
  check("a meeting ID gives the Join link", (await openLink())?.href === JOIN);
  await close();

  // Meet now: one meeting per tap, then copy or open.
  lines();
  await wait(ARMED_MS);
  await click(".calls-button", "Meet now");
  await quiet();
  const made = writes().filter(({ line }) => line === "POST /api/meetings/now");
  check("Meet now makes one meeting, with a send id", made.length === 1 && typeof made[0].body.id === "string" && made[0].body.id.length > 0, made);
  check("then offers its link to copy and to open", (await texts("dialog[open] .calls-link")).join() === JOIN && (await openLink())?.label === "Open in Teams" && (await texts("dialog[open] .calls-copy")).length === 1);
  await close();
  meet = () => ({ status: 504, body: { error: "maybe sent" } });
  await click(".calls-button", "Meet now");
  await quiet();
  const unclear = await dialogText();
  check("an unclear answer says it may exist and offers no retry", unclear.includes("may have been made") && (await texts("dialog[open] .dialog-button")).join() === "OK", unclear);
  await close();
  meet = () => ({ status: 503, body: { error: "teams not signed in" } });
  await click(".calls-button", "Meet now");
  await quiet();
  check("signed out, Meet now says so", (await texts(".toast")).some((said) => said.includes("Not connected to Teams")));
  await page.ev(() => document.querySelectorAll(".toast").forEach((node) => node.remove()));
  meet = () => ({ status: 503, body: "Service Unavailable" });
  await click(".calls-button", "Meet now");
  await quiet();
  const proxy = await dialogText();
  check("a 503 without the server's code is unclear, not signed out", proxy.includes("may have been made") && !(await texts(".toast")).some((said) => said.includes("Not connected")), proxy);
  await close();
  check("still nothing opened by itself", (await page.ev(() => window.opened)) === 0);

  // A phone.
  await page.size(390, 844, true);
  await page.ev(() => void (location.hash = "#/calls"));
  await quiet();
  const fits = await page.ev(() => {
    const view = document.querySelector(".calls-view").getBoundingClientRect();
    const header = document.querySelector(".calls-header");
    return view.width <= 390 && header.scrollWidth <= header.clientWidth && document.querySelectorAll(".calls-row").length === 4;
  });
  check("the Calls view fits a phone", fits);
}
