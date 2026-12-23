// The activity feed, the unread numbers, the notification settings and the service worker. The
// feed marks nothing by being shown; what may have failed is never shown as done.
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import vm from "node:vm";

const FEED = "GET /api/activity";
const BADGE = "GET /api/activity/badge";
const READ_ALL = "POST /api/activity/read";
const PUT = "PUT /api/push/subscription";
const DELETE = "DELETE /api/push/subscription";
const KEY = Buffer.alloc(65, 4).toString("base64url");
const OTHER_KEY = Buffer.alloc(65, 5).toString("base64url");
const ENDPOINT = "https://push.example/device-one";
const DEVICE = createHash("sha256").update(ENDPOINT).digest("base64url");
const NOT_SIGNED_IN = { status: 503, body: { error: "teams not signed in" } };
// No code of the server: a gateway in front of it gave up, say.
const NO_WORD = { status: 504, headers: { "content-type": "text/html" }, body: "<h1>Timeout</h1>" };

// Every page asks for its number.
export function routes(mock) {
  mock.route("GET", "/api/activity/badge", () => ({ body: { activity: 0, total: 0 } }));
}

function daysAgo(days) {
  const date = new Date();
  // Noon, so that a day has its rows whatever the time is; today is now.
  if (days > 0) date.setHours(12, 0, 0, 0);
  date.setDate(date.getDate() - days);
  return date.toISOString();
}

function activity(id, kind, more = {}) {
  return {
    id, kind, read: true, at: daysAgo(0), actor: { id: "u-mara", name: "Mara Lindqvist" }, headline: `Headline ${id}`,
    detail: `detail ${id}`, glyph: null, location: null, event: null, recap: false, href: "#/chat/c1/m119", link: null, ...more,
  };
}

// Before the page's own scripts: a browser's push, as `check.push` in the storage describes it.
function fakePush() {
  const setup = JSON.parse(localStorage.getItem("check.push") || "{}");
  window.pushLog = [];
  window.appBadge = [];
  navigator.setAppBadge = async (count) => void appBadge.push(count);
  navigator.clearAppBadge = async () => void appBadge.push(0);
  if (setup.real) return;
  const bytes = (key) => Uint8Array.from(atob(key.replaceAll("-", "+").replaceAll("_", "/")), (c) => c.charCodeAt(0)).buffer;
  const subscription = (endpoint, key) => ({
    endpoint,
    options: { applicationServerKey: bytes(key) },
    toJSON: () => ({ endpoint, expirationTime: null, keys: { p256dh: "invented-p256dh", auth: "invented-auth" } }),
    async unsubscribe() {
      pushLog.push(`unsubscribe ${endpoint}`);
      if (setup.stuck) throw new Error("stuck");
      made = null;
      return true;
    },
  });
  let made = setup.subscribed ? subscription(setup.subscribed, setup.key) : null;
  const registration = {
    pushManager: {
      getSubscription: async () => made,
      async subscribe({ userVisibleOnly, applicationServerKey }) {
        pushLog.push(`subscribe ${userVisibleOnly} ${applicationServerKey}`);
        made ||= subscription(setup.endpoint, applicationServerKey);
        return made;
      },
    },
  };
  const worker = Object.assign(new EventTarget(), {
    ready: Promise.resolve(registration),
    getRegistration: async () => registration,
    async register(url, options) {
      pushLog.push(`register ${url} ${JSON.stringify(options)}`);
      return registration;
    },
  });
  Object.defineProperty(navigator, "serviceWorker", { configurable: true, value: worker });
  window.PushManager = function PushManager() {};
  window.Notification = {
    permission: setup.permission || "default",
    async requestPermission() {
      pushLog.push("ask");
      window.Notification.permission = setup.answer || "granted";
      return window.Notification.permission;
    },
  };
  if (setup.unsupported) for (const name of ["PushManager", "Notification"]) delete window[name];
  if (setup.iphone) Object.defineProperty(navigator, "standalone", { value: false });
  if (setup.http) Object.defineProperty(window, "isSecureContext", { value: false });
}

export default async function (checks) {
  await checks.page.send("Page.addScriptToEvaluateOnNewDocument", { source: `(${fakePush})()` });
  await feedChecks(checks);
  await settingsChecks(checks);
  await workerChecks(checks);
}

async function feedChecks({ mock, page, check, quiet, hold, start, count }) {
  let badge = { activity: 3, total: 5 };
  let items = [
    activity("a1", "mention", { read: false, location: "Release crew" }),
    activity("a2", "reaction", { read: false, glyph: "\u{1F389}", href: "#/chat/c2/m119" }),
    activity("a3", "reply", { at: daysAgo(1) }),
    activity("a4", "app", {
      at: daysAgo(10), read: false, recap: true, href: null, link: "https://recap.example/one",
      event: { start: "2026-11-05T09:00:00", end: "2026-11-05T10:00:00" },
    }),
    activity("a5", "team", { at: daysAgo(12), read: false, href: null, link: "javascript:alert(1)" }),
  ];
  const markRead = (id) => (items = items.map((item) => (item.id === id || !id ? { ...item, read: true } : item)));
  mock.route("GET", "/api/activity/badge", () => ({ body: badge }));
  mock.route("GET", "/api/activity", () => ({ body: { items } }));
  mock.route("POST", /^\/api\/activity\/([^/]+)\/read$/, ({ params }) => markRead(params[0]) && { status: 204 });
  mock.route("POST", "/api/activity/read", () => markRead() && { status: 201, body: {} });
  const go = async (hash, held) => {
    await page.ev((to) => void (location.hash = to), hash);
    await quiet(held);
  };
  const row = (id) => `[...document.querySelectorAll(".activity-push-row")].find((row) => row.textContent.includes("Headline ${id}"))`;
  const press = async (id, part, held) => {
    await page.ev(`${row(id)}.querySelector(".activity-push-${part}").click()`);
    await quiet(held);
  };
  const rowText = () => page.ev(() => [...document.querySelectorAll(".activity-push .chat-list > *")].map((node) => node.querySelector(".activity-push-headline")?.textContent || node.textContent));
  const unread = () => page.ev(() => [...document.querySelectorAll(".activity-push-row.unread")].map((node) => node.querySelector(".activity-push-headline").textContent.at(-1)).join(""));
  const pill = async (label) => {
    await page.ev((text) => [...document.querySelectorAll(".activity-push-pills button")].find((node) => (node.title || node.textContent) === text).click(), label);
    await quiet();
  };
  const railBadge = () => page.ev(() => document.querySelector('.rail a[href="#/activity"] .rail-badge')?.textContent);
  const toast = () => page.ev(() => {
    const text = document.querySelector(".toast")?.textContent;
    document.querySelector(".toast")?.remove();
    return text;
  });
  const posts = (calls) => calls.filter(({ line }) => line.startsWith("POST /api/activity"));
  const hash = () => page.ev(() => location.hash);

  await start();
  let calls = mock.take();
  check("the page asks for its numbers once, and not for the feed", count(calls, BADGE) === 1 && count(calls, FEED) === 0, calls);
  check("the rail and the app's icon show them", (await railBadge()) === "3" && (await page.ev(() => appBadge.join())) === "5");
  badge = { activity: 0, total: 0 };
  mock.arrive("c1");
  mock.tell({ type: "activity" });
  await quiet();
  calls = mock.take();
  check("a burst is one question, the closed feed is not fetched", count(calls, BADGE) === 1 && count(calls, FEED) === 0, calls);
  check("no number at zero", (await railBadge()) === undefined && (await page.ev(() => appBadge.at(-1))) === 0);

  await go("#/activity");
  let seen = await rowText();
  check(
    "the feed, by day",
    seen.join() === "Today,Headline a1,Headline a2,Yesterday,Headline a3,Earlier,Headline a4,Headline a5",
    seen,
  );
  const looks = await page.ev(() => {
    const rows = [...document.querySelectorAll(".activity-push-row")];
    const link = rows[3].firstChild;
    return [
      rows[0].querySelector(".activity-push-marker").textContent,
      rows[1].querySelector(".activity-push-marker").textContent,
      rows[0].firstChild.getAttribute("href"),
      rows[0].querySelector(".activity-push-extra").textContent,
      rows[3].querySelector(".activity-push-extra").textContent,
      [link.href, link.target, link.rel].join(" "),
      rows[3].querySelector(".activity-push-recap") !== null,
      rows[4].firstChild.tagName,
      document.querySelectorAll(".activity-push .activity-push-open button, .activity-push a button").length,
    ];
  });
  const wanted = ["@", "\u{1F389}", "#/chat/c1/m119", "Release crew", "Nov 5, 09:00 - 10:00", "https://recap.example/one _blank noopener noreferrer", true, "BUTTON", 0];
  check("markers, place, event, links; an unsafe link opens nothing", JSON.stringify(looks) === JSON.stringify(wanted), looks);

  // Nothing of this is a tap on a row.
  mock.take();
  await page.ev(() => {
    for (const node of document.querySelectorAll(".activity-push-row *")) {
      for (const type of ["pointerover", "mouseover", "mouseenter"]) node.dispatchEvent(new MouseEvent(type, { bubbles: true }));
      node.focus?.();
    }
    document.querySelector(".activity-push .chat-list").scrollTop = 500;
  });
  await pill("@Mentions");
  check("a filter keeps its rows", (await rowText()).join() === "Today,Headline a1");
  await pill("Unread");
  check("the unread ones", (await unread()) === "1245" && (await rowText()).length === 6);
  await pill("More filters");
  await pill("Missed calls");
  check("an empty filter says so", (await rowText()).join() === "No missed calls");
  check("a filter behind the arrow stays in view", await page.ev(() => document.querySelector(".filter-pill.active").textContent === "Missed calls" && document.querySelector(".activity-push-more") === null));
  await pill("All");
  await go("#/");
  await go("#/activity");
  mock.tell({ type: "resync" });
  await quiet();
  calls = mock.take();
  check("showing, hovering, focusing and filtering write nothing", calls.every(({ line }) => /^(GET|HEAD) /.test(line)), calls);
  check("the open feed is fetched again: on opening and after a drop", count(calls, FEED) === 2, calls);
  mock.arrive("c1");
  mock.tell({ type: "activity" });
  mock.tell({ type: "activity" });
  await quiet();
  check("and once for a burst of news", count(mock.take(), FEED) === 1);

  // The dot.
  await page.ev(`window.kept = ${row("a5")}; kept.querySelector(".activity-push-mark").focus()`);
  await press("a5", "mark");
  calls = posts(mock.take());
  check("the dot marks once and opens nothing", calls.length === 1 && calls[0].line === "POST /api/activity/a5/read" && (await hash()) === "#/activity", calls);
  check("the row stays, with the focus", await page.ev(() => kept.isConnected && kept.querySelector(".activity-push-mark").hidden && document.activeElement === kept.firstChild));
  await press("a5", "open");
  check("a read row marks nothing", posts(mock.take()).length === 0);

  // Failures: with the server's word, and without.
  for (const [answer, said] of [[NOT_SIGNED_IN, "Not marked as read"], [NO_WORD, "Maybe not marked as read"], [{ drop: true }, "Maybe not marked as read"]]) {
    const { held, release } = hold();
    const undo = mock.route("POST", /^\/api\/activity\/(.+)$/, () => held);
    await press("a2", "mark", 1);
    const during = await unread();
    check("a mark shows at once, and holds back Mark all", during === "14" && (await page.ev(() => document.querySelector(".activity-push-all").disabled)), during);
    // An answer from before the mark must not undo it.
    mock.tell({ type: "activity" });
    await quiet(1);
    check("news meanwhile leave it", (await unread()) === "14");
    mock.take();
    release(answer);
    await quiet();
    undo();
    const [after, told] = [await unread(), await toast()];
    calls = mock.take();
    // The browser itself repeats a call whose connection broke.
    const once = answer.drop || posts(calls).length === 0;
    check(`put back: ${said}`, after === "124" && told === said && count(calls, FEED) === 1 && once, [after, told, calls]);
  }

  // Answers out of order: only the newest question counts.
  const old = hold();
  const undo = mock.route("GET", "/api/activity", () => old.held);
  mock.tell({ type: "activity" });
  await quiet(1);
  undo();
  mock.tell({ type: "activity" });
  await quiet(1);
  old.release({ body: { items: [] } });
  await quiet();
  check("an old answer is ignored", (await rowText()).length === 8);

  // A tap on a row, with the filter that then drops it.
  await pill("Unread");
  mock.take();
  await press("a2", "open");
  calls = posts(mock.take());
  check("a tap on a row marks it once and opens the chat", calls.length === 1 && calls[0].line === "POST /api/activity/a2/read" && (await hash()) === "#/chat/c2/m119", calls);
  await go("#/activity");
  await pill("All");

  mock.take();
  await page.ev(() => {
    document.querySelector(".activity-push-all").click();
    document.querySelector(".activity-push-all").click();
  });
  await quiet();
  calls = posts(mock.take());
  check("mark all goes once, with an id", calls.length === 1 && calls[0].line === READ_ALL && /^[0-9a-f]{32}$/.test(calls[0].body.id), calls);
  check("then there is nothing left to mark", (await unread()) === "" && (await page.ev(() => document.querySelector(".activity-push-all").disabled)));

  // A post in a channel, before and after there is a view for channels.
  await page.ev(async () => {
    const { views } = await import("/registry.js");
    const at = views.findIndex((view) => view.id === "teams");
    window.teamsView = at < 0 ? { id: "teams", create: () => ({ open() {} }) } : views.splice(at, 1)[0];
  });
  const post = "#/activity/channel/19%3Ademo%40thread.tacv2/17%2F1";
  await go(post);
  check("a channel without a view for channels: the chats", (await hash()) === "#/");
  await page.ev(async () => (await import("/registry.js")).views.push(teamsView));
  const length = await page.ev(() => history.length);
  await go(post);
  check("with one: its post, in place of the address", (await hash()) === "#/teams/19%3Ademo%40thread.tacv2/post/17%2F1" && (await page.ev(() => history.length)) === length + 1);
  await go("#/activity/channel/19%3Ademo%40thread.tacv2");
  check("or the channel", (await hash()) === "#/teams/19%3Ademo%40thread.tacv2");

  const failing = mock.route("GET", "/api/activity", () => ({ status: 502, body: { error: "teams" } }));
  await page.size(390, 844, true);
  await page.ev(() => void (location.hash = "#/activity"));
  await page.send("Page.reload");
  await page.until(() => document.querySelector(".activity-push-empty") !== null);
  await quiet();
  check("a feed that cannot load does not say it is empty", (await rowText()).join() === "Could not load your activity.");
  failing();
  items = items.map((item) => ({ ...item, read: false, headline: `${item.headline} with a long text that needs a second line and is cut after it, whatever it says` }));
  mock.tell({ type: "activity" });
  await quiet();
  const phone = await page.ev(() => {
    const seen = (selector) => document.querySelector(selector)?.getClientRects().length > 0;
    const mark = document.querySelector(".activity-push-mark").getBoundingClientRect();
    return {
      panes: [seen(".activity-push"), seen(".activity-push-rest"), seen(".tab-bar")].join(),
      wide: document.querySelector(".activity-push .chat-list").scrollWidth <= innerWidth,
      mark: [mark.width, mark.height, mark.right <= innerWidth].join(),
      lines: document.querySelector(".activity-push-headline").getBoundingClientRect().height,
    };
  });
  check("a phone: the feed alone, two lines at most, a dot for a finger", JSON.stringify(phone) === '{"panes":"true,false,true","wide":true,"mark":"44,44,true","lines":36}', phone);
  await page.size(1440, 900);
}

async function settingsChecks({ mock, page, check, quiet, start }) {
  const server = { key: KEY, preview: true, devices: [] };
  const known = (more = {}) => ({ id: DEVICE, preview: true, mentions_only: false, ...more });
  mock.route("GET", "/api/push/key", () => ({ body: server }));
  mock.route("PUT", "/api/push/subscription", ({ body }) => {
    const id = createHash("sha256").update(body.endpoint).digest("base64url");
    server.devices = [{ id, preview: body.preview, mentions_only: body.mentions_only }];
    return { body: { id } };
  });
  mock.route("DELETE", "/api/push/subscription", () => ((server.devices = []), { status: 204 }));
  // Loads the settings in a browser as `setup` says.
  const open = async (setup) => {
    await page.ev((value) => {
      localStorage.setItem("check.push", JSON.stringify(value));
      location.hash = "#/settings";
    }, { endpoint: ENDPOINT, key: KEY, ...setup });
    mock.take();
    await start();
    await page.ev(() => void (location.hash = "#/settings"));
    await page.until(() => document.querySelector(".activity-push-settings") !== null);
    await quiet();
  };
  const writes = () => mock.take().filter(({ line }) => !/^(GET|HEAD) |^SOCKET$/.test(line));
  const log = () => page.ev(() => pushLog.splice(0));
  // Each control: x on, o off, in brackets when disabled; then the note.
  const state = () => page.ev(() => {
    const controls = [...document.querySelectorAll(".activity-push-switch")].map((node) => {
      const set = node.checked ? "x" : "o";
      return node.disabled ? `(${set})` : set;
    });
    const note = document.querySelector(".activity-push-note");
    return `${controls.join("")}${document.querySelector(".activity-push-test").disabled ? " no test" : ""}${note.hidden ? "" : ` ${note.textContent}`}`;
  });
  const flip = async (index) => {
    // What ran before the first await, in the tap itself.
    const inTap = await page.ev((at) => {
      document.querySelectorAll(".activity-push-switch")[at].click();
      return pushLog.join();
    }, index);
    await quiet();
    return inTap;
  };
  const toast = () => page.ev(() => {
    const text = document.querySelector(".toast")?.textContent;
    document.querySelector(".toast")?.remove();
    return text;
  });
  const is = (name, got, want) => check(name, JSON.stringify(got) === JSON.stringify(want), got);

  for (const [name, setup, said] of [
    ["denied", { permission: "denied" }, "Notifications are blocked."],
    ["no push", { unsupported: true }, "This browser does not support notifications."],
    ["an iPhone in Safari", { unsupported: true, iphone: true }, "First add this app to the Home Screen: tap Share, then Add to Home Screen."],
    ["plain http", { http: true }, "Notifications need a secure connection."],
  ]) {
    await open(setup);
    const shown = await state();
    check(`${name}: off, and why`, shown.startsWith(`(o)(x)(o) no test ${said}`), shown);
    is(`${name}: nothing written`, [writes(), await log()], [[], []]);
  }

  await open({ permission: "granted" });
  is("off: only the first switch can be used", await state(), "o(x)(o) no test");
  is("drawing it writes nothing", [writes(), await log()], [[], []]);

  // On.
  const inTap = await flip(0);
  is("the permission is asked within the tap", inTap, "ask");
  is("it is on", [await state(), await toast()], ["xxo", undefined]);
  is("registered and subscribed as it must be", await log(), ["ask", 'register /sw.js {"scope":"/","updateViaCache":"none"}', `subscribe true ${KEY}`]);
  const keys = { p256dh: "invented-p256dh", auth: "invented-auth" };
  is("the server got the device once", writes(), [{ line: PUT, body: { endpoint: ENDPOINT, keys, preview: true, mentions_only: false } }]);
  await flip(1);
  await flip(2);
  is("the choices are saved for this device", writes().map(({ line, body }) => [line, body.endpoint, body.preview, body.mentions_only]), [[PUT, ENDPOINT, false, false], [PUT, ENDPOINT, false, true]]);
  is("and shown", await state(), "xox");
  const failing = mock.route("PUT", "/api/push/subscription", () => ({ status: 500, body: { error: "store" } }));
  await flip(1);
  is("a choice that was not saved goes back", [await state(), await toast()], ["xox", "Not saved"]);
  failing();

  // The test.
  for (const [answer, said] of [
    [{ body: { sent: true } }, "Test notification sent"],
    [{ body: { sent: false } }, "Not sent: this is the demo"],
    [{ status: 502, body: { error: "not sent" } }, "Not sent"],
    [{ status: 504, body: { error: "maybe sent" } }, "Maybe sent"],
    [NO_WORD, "Maybe sent"],
    [{ status: 404, body: { error: "not found" } }, "Not sent: turn notifications on again"],
  ]) {
    writes();
    const undo = mock.route("POST", "/api/push/test", () => answer);
    await page.ev(() => document.querySelector(".activity-push-test").click());
    await quiet();
    undo();
    is(`the test: ${said}`, [await toast(), writes()], [said, [{ line: "POST /api/push/test", body: { id: DEVICE } }]]);
  }

  // Off, and off although one of the two halves fails.
  await log();
  await flip(0);
  is("off again, here and on the server", [await state(), writes(), await log()], ["o(x)(o) no test", [{ line: DELETE, body: { id: DEVICE } }], [`unsubscribe ${ENDPOINT}`]]);
  server.devices = [known()];
  await open({ permission: "granted", subscribed: ENDPOINT });
  is("on, as the browser and the server say", [await state(), writes(), await log()], ["xxo", [], []]);
  const refusing = mock.route("DELETE", "/api/push/subscription", () => ({ status: 500, body: { error: "store" } }));
  await flip(0);
  is("the server fails: the browser ends it", [await state(), await toast(), await log()], ["o(x)(o) no test", undefined, [`unsubscribe ${ENDPOINT}`]]);
  await open({ permission: "granted", subscribed: ENDPOINT, stuck: true });
  await flip(0);
  is("both fail: it is still on", [await state(), await toast()], ["xxo", "Not turned off"]);
  refusing();
  await flip(0);
  is("the browser fails: the server ends it", [await state(), await toast()], ["o(x)(o) no test", undefined]);

  // A subscription the server cannot use, or does not know, is not "on".
  await open({ permission: "granted", subscribed: "https://push.example/old", key: OTHER_KEY });
  is("another key is not on", await state(), "o(x)(o) no test");
  await flip(0);
  is("turning on replaces it", [(await log()).slice(2), await state()], [["unsubscribe https://push.example/old", `subscribe true ${KEY}`], "xxo"]);

  // A PUT that fails.
  server.devices = [];
  await open({});
  const refused = mock.route("PUT", "/api/push/subscription", () => ({ status: 503, body: { error: "store" } }));
  await flip(0);
  is("refused: not on, and not subscribed", [await state(), await toast(), (await log()).at(-1)], ["o(x)(o) no test", "Not turned on", `unsubscribe ${ENDPOINT}`]);
  refused();
  const lost = mock.route("PUT", "/api/push/subscription", () => ((server.devices = [known()]), NO_WORD));
  await flip(0);
  is("no word, but done: it is on", [await state(), await toast()], ["xxo", undefined]);
  lost();
  server.devices = [];
  await open({});
  const unknown = mock.route("PUT", "/api/push/subscription", () => NO_WORD);
  await flip(0);
  is("no word, and not seen: maybe not", [await state(), await toast()], ["o(x)(o) no test", "Maybe not turned on"]);
  unknown();
  await open({ answer: "denied" });
  await flip(0);
  const refusedByUser = await state();
  check("the user says no: why it is off, nothing sent", refusedByUser.includes("Notifications are blocked.") && writes().length === 0 && (await log()).join() === "ask", refusedByUser);

  // Back from the browser's settings.
  await open({ permission: "denied" });
  await page.ev(() => void (Notification.permission = "granted"));
  mock.tell({ type: "resync" });
  await quiet();
  is("allowed meanwhile: it can be turned on", await state(), "o(x)(o) no test");
  const gone = mock.route("GET", "/api/push/key", () => ({ status: 500, body: { error: "store" } }));
  mock.tell({ type: "resync" });
  await quiet();
  is("without the server's word nothing can be changed", await state(), "(o)(o)(o) no test Could not load the notification settings.");
  gone();

  // From the worker: a tapped notification.
  const tell = (data) => page.ev((data) => navigator.serviceWorker.dispatchEvent(new MessageEvent("message", { data })), data);
  for (const bad of [null, { type: "open" }, { type: "open", href: "https://example.com/" }, { type: "open", href: 7 }, { type: "other", href: "#/chat/c1" }]) await tell(bad);
  const before = await page.ev(() => location.hash);
  await tell({ type: "open", href: "#/chat/c1" });
  await quiet();
  is("a tapped notification opens its chat, and nothing else", [before, await page.ev(() => location.hash)], ["#/settings", "#/chat/c1"]);
  // A login proxy brought the page back without its address.
  await page.ev(() => history.replaceState(null, "", "/"));
  await page.send("Page.reload");
  await page.until(() => document.querySelector(".chat-row") !== null);
  await quiet();
  is("after a login, the tapped chat opens", await page.ev(() => location.hash), "#/chat/c1");
  await page.ev(() => history.replaceState(null, "", "/"));
  await page.send("Page.reload");
  await page.until(() => document.querySelector(".chat-row") !== null);
  await quiet();
  is("and only once", await page.ev(() => location.hash), "");
  await page.send("Page.navigate", { url: `${mock.url}/?open=%23%2Fchat%2Fc2` });
  await page.until(() => document.querySelector(".chat-row") !== null);
  await quiet();
  is("a new window opens the chat it names", await page.ev(() => location.pathname + location.search + location.hash), "/#/chat/c2");
  await page.send("Page.navigate", { url: `${mock.url}/?open=https%3A%2F%2Fexample.com%2F` });
  await page.until(() => document.querySelector(".chat-row") !== null);
  await quiet();
  is("and no other address", await page.ev(() => location.pathname + location.search + location.hash), "/");
  const reloadAt = async () => {
    await page.ev(() => history.replaceState(null, "", "/"));
    await page.send("Page.reload");
    await page.until(() => document.querySelector(".chat-row") !== null);
    await quiet();
    return page.ev(() => location.hash);
  };
  // Gone to another chat meanwhile: a login later does not go back.
  await tell({ type: "open", href: "#/chat/c1" });
  await quiet();
  await page.ev(() => void (location.hash = "#/chat/c2"));
  await quiet();
  is("not after going elsewhere", await reloadAt(), "");
  // A resync can come before the server is reached (the page back from the background, a login
  // proxy about to send it through its login): the address is kept for that login.
  await tell({ type: "open", href: "#/chat/c1" });
  await quiet();
  mock.tell({ type: "resync" });
  await quiet();
  is("kept after a resync, for a login that follows", await reloadAt(), "#/chat/c1");
  await page.ev(() => void (location.hash = "#/"));
  await quiet();
  // A new window while the login is gone: the proxy's login brings it back without its address.
  await page.ev(() => sessionStorage.removeItem("rt.login-reload"));
  mock.proxy = { status: 401, body: "log in" };
  await page.send("Page.navigate", { url: `${mock.url}/?open=%23%2Fchat%2Fc2` });
  await quiet();
  mock.proxy = null;
  is("a new window opens its chat after a login", await reloadAt(), "#/chat/c2");
  is("and once it got through, not again", await reloadAt(), "");
  await page.ev(() => sessionStorage.removeItem("rt.login-reload"));
}

async function workerChecks({ mock, page, check, quiet }) {
  const source = readFileSync(join(import.meta.dirname, "../../../web/sw.js"), "utf8");
  const is = (name, got, want) => check(name, JSON.stringify(got) === JSON.stringify(want), got);
  // Runs one event in a worker that only has what is given here; `log` is what it did.
  async function run(type, event, { windows = [], canFocus = true, badge = true } = {}) {
    const log = [];
    const handlers = {};
    const self = {
      addEventListener: (name, handler) => (handlers[name] = handler),
      registration: { showNotification: async (title, options) => void log.push([title, { ...options }]) },
      navigator: badge ? { setAppBadge: async (count) => (log.push(["badge", count]), Promise.reject(new Error("refused"))) } : {},
      clients: {
        matchAll: async (options) => (log.push(["matchAll", options]), windows.map(([name, url, more]) => ({
          url,
          focused: false,
          visibilityState: "hidden",
          ...more,
          postMessage: (message) => log.push(["post", name, message]),
          focus: async () => {
            if (!canFocus) throw new Error("not allowed");
            log.push(["focus", name]);
          },
        }))),
        openWindow: async (url) => void log.push(["open", url]),
      },
    };
    vm.runInNewContext(source, { self, URL });
    const waits = [];
    handlers[type]({ ...event, waitUntil: (work) => waits.push(work) });
    await Promise.all(waits);
    return { log, handlers: Object.keys(handlers) };
  }
  const data = (text) => ({ data: { json: () => JSON.parse(text) } });

  const asked = ["matchAll", { type: "window", includeUncontrolled: true }];
  const pushed = { title: "Jonas Ortega", body: "Ready for the demo?", tag: "chat-1", href: "#/chat/c1", badge: 4 };
  const good = await run("push", data(JSON.stringify(pushed)));
  is("the worker only takes pushes and taps", good.handlers, ["push", "notificationclick"]);
  const shown = (silent) => ["Jonas Ortega", { body: "Ready for the demo?", icon: "/icon.png", tag: "chat-1", data: { href: "#/chat/c1" }, silent }];
  is("a push shows one notification and the number", good.log, [asked, ["badge", 4], shown(false)]);
  const plain = [asked, ["Rusty Teams", { body: "New message", icon: "/icon.png", data: {}, silent: false }]];
  for (const [name, event] of [["missing", { data: null }], ["broken", data("{")], ["null", data("null")], ["odd", data('{"title":7,"tag":{}}')]]) {
    is(`a ${name} payload still shows one`, (await run("push", event)).log, plain);
  }
  is("without numbers on icons", (await run("push", data(JSON.stringify(pushed)), { badge: false })).log.length, 2);
  // The app on the screen plays its own sound: only that one makes the notification silent.
  for (const [name, windows, silent] of [
    ["the app on the screen", [["app", "https://teams.example/#/chat/c2", { visibilityState: "visible" }]], true],
    ["the app hidden", [["app", "https://teams.example/#/chat/c2"]], false],
    ["another page on the screen", [["login", "https://teams.example/login", { visibilityState: "visible" }]], false],
  ]) {
    const { log } = await run("push", data(JSON.stringify(pushed)), { windows, badge: false });
    is(`${name}: ${silent ? "silent" : "with its sound"}`, log, [asked, shown(silent)]);
  }

  const tap = async (href, setup) => {
    let closed = 0;
    const { log } = await run("notificationclick", { notification: { close: () => (closed += 1), data: href === undefined ? null : { href } } }, setup);
    check("the notification closes", closed === 1);
    return log;
  };
  const windows = [
    ["login", "https://teams.example/login"],
    ["hidden", "https://teams.example/#/calendar"],
    ["visible", "https://teams.example/#/", { visibilityState: "visible" }],
    ["focused", "https://teams.example/", { focused: true, visibilityState: "visible" }],
  ];
  const opened = (name, href) => [asked, ["focus", name], ["post", name, { type: "open", href }]];
  is("a tap goes to the focused window", await tap("#/chat/c1", { windows }), opened("focused", "#/chat/c1"));
  is("else to a visible one", await tap("#/chat/c1", { windows: windows.slice(0, 3) }), opened("visible", "#/chat/c1"));
  is("else to any", await tap("#/chat/c1", { windows: windows.slice(0, 2) }), opened("hidden", "#/chat/c1"));
  is("a window on another path is not the app", await tap("#/chat/c1", { windows: windows.slice(0, 1) }), [asked, ["open", "/?open=%23%2Fchat%2Fc1#/chat/c1"]]);
  is("no window: a new one", await tap("#/chat/c1"), [asked, ["open", "/?open=%23%2Fchat%2Fc1#/chat/c1"]]);
  is("a window that cannot be focused: a new one", await tap("#/chat/c1", { windows, canFocus: false }), [asked, ["open", "/?open=%23%2Fchat%2Fc1#/chat/c1"]]);
  for (const bad of [undefined, 7, "https://example.com/", "//example.com", "/login"]) {
    is(`a bad address opens the app: ${bad}`, await tap(bad), [asked, ["open", "/?open=%23%2F#/"]]);
  }

  // The real one, in the browser: it registers under the page's rules and controls the app.
  await page.ev(() => localStorage.setItem("check.push", '{"real":true}'));
  await page.send("Page.reload");
  await page.until(() => document.querySelector(".chat-row") !== null);
  const real = await page.ev(async () => {
    await navigator.serviceWorker.register("/sw.js", { scope: "/", updateViaCache: "none" });
    const { active, scope } = await navigator.serviceWorker.ready;
    return [new URL(active.scriptURL).pathname, new URL(scope).pathname];
  });
  is("the browser takes the worker", real, ["/sw.js", "/"]);
  // A login page in its place never becomes the worker.
  const login = mock.route("GET", "/sw.js", () => ({ status: 302, headers: { location: "/" } }));
  const kept = await page.ev(async () => {
    const registration = await navigator.serviceWorker.getRegistration("/");
    const refused = await registration.update().then(() => false, () => true);
    return [refused, new URL(registration.active.scriptURL).pathname];
  });
  is("a login page in its place is refused, the worker stays", kept, [true, "/sw.js"]);
  login();
  await quiet();
}
