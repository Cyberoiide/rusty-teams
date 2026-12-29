// The sign-in panel: the notice opens it, it says the server signs in by itself, streams the login
// over a stand-in socket only once there is one, takes taps, swipes and a phone's keyboard, and
// reloads when signed in.

// Every page asks once it is signed out; like `--demo`, there is no sign-in to show by default.
export function routes(mock) {
  mock.route("GET", "/api/signin/status", () => ({ body: { available: false } }));
}

// Before the page's own scripts: the sign-in socket is a stand-in the check drives, any other the
// real one.
function fakeSockets() {
  const Real = window.WebSocket;
  window.signinSockets = [];
  function Fake(url) {
    if (!String(url).endsWith("/signin/ws")) return new Real(url);
    const socket = {
      url: String(url),
      readyState: 0,
      sent: [],
      send(text) {
        this.sent.push(JSON.parse(text));
      },
      close() {
        if (this.readyState === 3) return;
        this.readyState = 3;
        this.onclose?.({ code: 1000 });
      },
      tell(message) {
        this.onmessage?.({ data: JSON.stringify(message) });
      },
      end(code) {
        this.readyState = 3;
        this.onclose?.({ code });
      },
    };
    window.signinSockets.push(socket);
    setTimeout(() => {
      socket.readyState = 1;
      socket.onopen?.();
    }, 0);
    return socket;
  }
  Object.assign(Fake, { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 });
  window.WebSocket = Fake;
}

export default async function ({ mock, page, check, quiet, start }) {
  let signedIn = false;
  let available = true;
  mock.route("GET", "/api/status", () => ({ body: { teams_signed_in: signedIn, me: { id: "me", name: "Dana Demo" } } }));
  mock.route("GET", "/api/signin/status", () => ({ body: { available } }));
  await page.send("Page.addScriptToEvaluateOnNewDocument", { source: `(${fakeSockets})()` });
  await start();

  const socket = () => page.ev(() => {
    const socket = window.signinSockets.at(-1);
    return socket && { url: socket.url, open: socket.readyState === 1, sent: socket.sent };
  });
  const take = () => page.ev(() => window.signinSockets.at(-1).sent.splice(0));
  const tell = (message) => page.ev((message) => window.signinSockets.at(-1).tell(message), message);
  const showPage = (state) =>
    page.ev((state) => {
      Object.defineProperty(document, "visibilityState", { configurable: true, get: () => state });
      document.dispatchEvent(new Event("visibilitychange"));
    }, state);
  const statusLine = () => page.ev(() => document.querySelector(".signin-embed-status")?.textContent);
  // A dialog tells it closed a moment later.
  const closePanel = async () => {
    await page.ev(() => document.querySelector(".signin-embed-dialog .dialog-close").click());
    return page.until(() => document.querySelector(".signin-embed-dialog") === null);
  };

  const openPanel = async () => {
    await page.until(() => document.querySelector(".sidebar-notice .notice-action") !== null);
    await page.ev(() => document.querySelector(".sidebar-notice .notice-action").click());
    return page.until(() => window.signinSockets.at(-1)?.readyState === 1);
  };
  const stageShown = () => page.ev(() => !document.querySelector(".signin-embed-stage").hidden);

  await page.until(() => document.querySelector(".sidebar-notice .notice-action") !== null);
  await quiet();
  check("a sign-out opens nothing by itself", await page.ev(() => document.querySelector(".signin-embed-dialog") === null && window.signinSockets.length === 0));
  check("the notice opens the panel", await openPanel());
  const opened = await socket();
  check("it opens the sign-in socket, with no token", opened?.url.endsWith("/signin/ws") && opened.sent.every((m) => m.type !== "auth"), opened);

  await tell({ type: "status", signed_in: false, repairing: true });
  check("the server signs in by itself: it says so and shows no page", (await statusLine()) === "Signing in..." && !(await stageShown()));

  // A frame of 400x300, drawn in the page.
  const frame = await page.ev(() => {
    const canvas = document.createElement("canvas");
    canvas.width = 400;
    canvas.height = 300;
    canvas.getContext("2d").fillRect(0, 0, 400, 300);
    return canvas.toDataURL("image/jpeg").split(",")[1];
  });
  await tell({ type: "status", signed_in: false, repairing: false, number: "42" });
  check("no number before its page is shown", await page.ev(() => document.querySelector(".signin-embed-number").hidden));
  await tell({ type: "frame", data: frame });
  check("a frame shows the login", await page.until(() => document.querySelector(".signin-embed-screen").naturalWidth === 400));
  check("and it says that Microsoft asks", (await statusLine()) === "Microsoft asks you to sign in" && (await stageShown()));
  await page.until(() => window.signinSockets.at(-1).sent.length > 0);
  const [viewport] = await take();
  check("it tells the size it has", viewport?.type === "viewport" && viewport.width > 500 && viewport.width < 700 && viewport.height > 300, viewport);

  const number = () => page.ev(() => {
    const node = document.querySelector(".signin-embed-number");
    return node.hidden ? null : node.textContent;
  });
  await tell({ type: "status", signed_in: false, repairing: false, number: "42" });
  check("the number for the Authenticator app is shown", (await number()) === "42" && (await statusLine()) === "Enter this number in your Authenticator app");
  await tell({ type: "status", signed_in: false, repairing: false, number: null });
  check("and goes once it is over", (await number()) === null && (await statusLine()) === "Microsoft asks you to sign in");
  await tell({ type: "status", signed_in: false, repairing: false, number: "17" });

  await tell({ type: "status", signed_in: false, repairing: true });
  check(
    "once the login is over, its picture goes",
    (await statusLine()) === "Signing in..." && !(await stageShown()) && (await number()) === null && (await page.ev(() => !document.querySelector(".signin-embed-screen").hasAttribute("src"))),
  );
  await tell({ type: "frame", data: frame });
  await page.until(() => document.querySelector(".signin-embed-screen").naturalWidth === 400 && window.signinSockets.at(-1).sent.length > 0);

  // Pointer events at the middle of the picture.
  const pointer = (type, pointerType, dy = 0) =>
    page.ev((type, pointerType, dy) => {
      const screen = document.querySelector(".signin-embed-screen");
      const box = screen.getBoundingClientRect();
      const init = { bubbles: true, pointerId: 7, pointerType, button: 0, clientX: box.left + box.width / 2, clientY: box.top + box.height / 2 - dy };
      screen.dispatchEvent(new PointerEvent(type, init));
    }, type, pointerType, dy);
  const focused = () => page.ev(() => document.activeElement?.className === "signin-embed-keys");

  await take();
  await pointer("pointerdown", "mouse");
  await pointer("pointerup", "mouse");
  let sent = await take();
  const near = (m, x, y) => Math.abs(m.x - x) < 2 && Math.abs(m.y - y) < 2;
  check(
    "a click goes to the login, in its own pixels",
    sent.length === 2 && sent[0].event === "down" && sent[1].event === "up" && sent.every((m) => m.type === "mouse" && near(m, 200, 150)),
    sent,
  );
  check("a click gives the keyboard to the hidden field", await focused());

  // What the field holds after a key, with the caret at `caret` (the end without one).
  const type = (value, inputType, caret = value.length, data = null) =>
    page.ev((value, inputType, caret, data) => {
      const keys = document.querySelector(".signin-embed-keys");
      keys.value = value;
      keys.setSelectionRange(caret, caret);
      keys.dispatchEvent(new InputEvent("input", { bubbles: true, inputType, data }));
      return keys.value;
    }, value, inputType, caret, data);
  const left = await type(" pa", "insertText");
  sent = await take();
  check("typed text goes as text, and leaves the field at once", left === " " && sent.length === 1 && sent[0].type === "text" && sent[0].text === "pa", [left, sent]);
  await type("", "deleteContentBackward");
  sent = await take();
  check("a phone's Backspace goes as the key", sent.map((m) => `${m.type} ${m.event} ${m.key}`).join() === "key down Backspace,key up Backspace", sent);
  await page.ev(() => {
    const keys = document.querySelector(".signin-embed-keys");
    keys.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", code: "Enter", bubbles: true, cancelable: true }));
  });
  sent = await take();
  check("Enter submits", sent.length === 1 && sent[0].key === "Enter" && sent[0].text === "\r", sent);

  // The caret moved before the placeholder (a phone's space-bar trackpad, Home).
  const before = await type("a ", "insertText", 1);
  sent = await take();
  check("text typed before the placeholder goes without it", before === " " && sent.length === 1 && sent[0].text === "a", [before, sent]);
  // A predictive word that starts with a space, before the placeholder.
  await type(" the ", "insertText", 4);
  sent = await take();
  check("a word with a space before the placeholder keeps its order", sent.length === 1 && sent[0].text === " the", sent);
  await type(" ", "insertText", 1, " ");
  sent = await take();
  check("a space typed over the selected placeholder goes", sent.length === 1 && sent[0].text === " ", sent);
  await type(" ", "insertCompositionText", 1);
  sent = await take();
  check("an unchanged field sends nothing", sent.length === 0, sent);
  await type("", "deleteContentForward");
  sent = await take();
  check("a forward Delete goes as Delete", sent.map((m) => `${m.event} ${m.key}`).join() === "down Delete,up Delete", sent);
  const key = (init) =>
    page.ev((init) => {
      const keys = document.querySelector(".signin-embed-keys");
      keys.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init }));
    }, init);
  await key({ key: "Home", code: "Home" });
  await key({ key: "End", code: "End" });
  sent = await take();
  check("Home and End go to the login", sent.map((m) => m.key).join() === "Home,End", sent);
  await key({ key: "Backspace", code: "Backspace", keyCode: 229 });
  await key({ key: "Enter", code: "Enter", isComposing: true });
  sent = await take();
  check("keys of a composition stay in it", sent.length === 0, sent);

  const streams = await page.ev(() => window.signinSockets.length);
  await showPage("hidden");
  check(
    "a page in the background ends its stream",
    (await page.ev(() => window.signinSockets.at(-1).readyState === 3)) && !(await stageShown()) && (await statusLine()) === "Connecting...",
  );
  await showPage("visible");
  check(
    "and starts it again when looked at",
    await page.until((streams) => window.signinSockets.length === streams + 1 && window.signinSockets.at(-1).readyState === 1, streams),
  );
  await tell({ type: "frame", data: frame });
  await page.until(() => !document.querySelector(".signin-embed-stage").hidden && window.signinSockets.at(-1).sent.length > 0);
  await take();

  await page.size(390, 844, true);
  await page.until(() => window.signinSockets.at(-1).sent.some((m) => m.type === "viewport"));
  const [narrow] = (await take()).filter((m) => m.type === "viewport");
  check("a phone tells its own width", narrow?.width > 300 && narrow.width <= 390, narrow);
  await page.ev(() => document.activeElement.blur());
  await pointer("pointerdown", "touch");
  await pointer("pointerup", "touch");
  sent = await take();
  check("a tap clicks", sent.map((m) => `${m.type} ${m.event}`).join() === "mouse down,mouse up", sent);
  check("a tap opens the phone's keyboard", await focused());
  await pointer("pointerdown", "touch");
  await pointer("pointermove", "touch", 40);
  await pointer("pointermove", "touch", 80);
  await pointer("pointerup", "touch", 80);
  sent = await take();
  check(
    "a swipe scrolls the login with the wheel and clicks nothing",
    sent.length === 2 && sent.every((m) => m.type === "mouse" && m.event === "wheel" && m.dy === 40 && m.dx === 0),
    sent,
  );

  check("closing ends the socket", (await closePanel()) && (await socket()).open === false);
  await page.send("Page.reload");
  await page.until(() => document.querySelector(".sidebar-notice .notice-action") !== null);
  await quiet();
  check("the notice opens it again", await openPanel());

  await page.ev(() => window.signinSockets.at(-1).end(1006));
  check("a lost server is not Microsoft's silence", (await statusLine()) === "Reconnecting...");
  await page.until(() => window.signinSockets.at(-1)?.readyState === 1);
  await page.ev(() => window.signinSockets.at(-1).end(4401));
  check("a refused socket points at the sign-in page", await page.ev(() => !document.querySelector(".signin-embed-fallback").hidden && document.querySelector(".signin-embed-detail").textContent.includes("Use the sign-in page")));
  await closePanel();

  // Signed in: the panel closes and the app loads again.
  await page.ev(() => document.querySelector(".sidebar-notice .notice-action").click());
  await page.until(() => window.signinSockets.at(-1)?.readyState === 1);
  await page.ev(() => void (window.before = true));
  signedIn = true;
  await tell({ type: "status", signed_in: true, repairing: false });
  check("signed in: the app loads again", await page.until(() => window.before === undefined && document.querySelector(".sidebar") !== null));
  await quiet();
  check("signed in: no panel", await page.ev(() => document.querySelector(".signin-embed-dialog") === null));

  signedIn = false;

  // Without a browser to sign in with (`--demo`): a placeholder, no socket.
  available = false;
  await page.send("Page.reload");
  await page.until(() => document.querySelector(".sidebar-notice .notice-action") !== null);
  await quiet();
  check("demo: no panel on its own", await page.ev(() => document.querySelector(".signin-embed-dialog") === null));
  await page.ev(() => document.querySelector(".sidebar-notice .notice-action").click());
  await page.until(() => document.querySelector(".signin-embed-placeholder") !== null);
  await quiet();
  check(
    "demo: the panel shows a placeholder and opens no socket",
    await page.ev(() => window.signinSockets.length === 0 && document.querySelector(".signin-embed-status").textContent.includes("demo mode")),
  );
}
