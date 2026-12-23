// Notifications of this browser while the app is closed: the section in the settings, and the way
// from a tapped notification (/sw.js) to its chat. Drawing the section only reads. What it shows
// is asked again after each change, from the browser and the server, never assumed.
import { api, AuthError, LoginExpired } from "../../api.js";
import { el } from "../../dom.js";
import { app, guard, live, settings } from "../../registry.js";
import { toast } from "../../ui.js";

let section = null;

// Whether a failed write may have been done all the same: no answer from the server, or one that
// says so.
export function unclear(error) {
  if (error instanceof AuthError || error instanceof LoginExpired) return false;
  return !error.code || error.code === "maybe sent";
}

const supported = () =>
  window.isSecureContext && "serviceWorker" in navigator && "PushManager" in window && "Notification" in window;

function whyNot() {
  if (!window.isSecureContext) return "Notifications need a secure connection. Open this app at an https address.";
  if (!supported()) {
    // Safari on an iPhone: only an app on the Home Screen can have them.
    return navigator.standalone === false
      ? "First add this app to the Home Screen: tap Share, then Add to Home Screen. Open it from there and turn notifications on."
      : "This browser does not support notifications.";
  }
  if (Notification.permission === "denied") {
    return "Notifications are blocked. Allow them for this app in the settings of the browser or iPhone.";
  }
  return "";
}

function base64url(buffer) {
  const text = btoa(String.fromCharCode(...new Uint8Array(buffer)));
  return text.replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

const deviceId = async (endpoint) =>
  base64url(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(endpoint)));

// A browser that does not tell the key gets the benefit of the doubt.
const madeWith = (subscription, key) => {
  const own = subscription.options?.applicationServerKey;
  return !own || base64url(own) === key;
};

async function currentSubscription() {
  const registration = await navigator.serviceWorker.getRegistration("/");
  return registration ? registration.pushManager.getSubscription() : null;
}

function switchLine(label, detail, onChange) {
  const input = el("input", "activity-push-switch");
  input.type = "checkbox";
  input.setAttribute("role", "switch");
  input.addEventListener("change", () => onChange(input.checked));
  const text = el("span", "activity-push-label", label, detail ? el("span", "activity-push-hint", detail) : null);
  return { input, line: el("label", "activity-push-setting", text, input) };
}

function createSection() {
  // What the server and the browser said last: `null` when that is not known.
  let server = null;
  let subscription = null;
  let id = null;
  let failed = false;
  let asked = 0;
  let busy = false;
  // The write of the change under way may have been done although it failed.
  let doubt = false;

  const on = switchLine("Notifications on this device", null, (wanted) => (wanted ? turnOn() : turnOff()));
  const preview = switchLine("Show message preview", 'Off: only "New message"', (wanted) => save({ preview: wanted }));
  const mentions = switchLine(
    "Only mentions and replies",
    "In group chats and channels. One-on-one chats always notify.",
    (wanted) => save({ mentions_only: wanted }),
  );
  const note = el("p", "activity-push-note");
  note.setAttribute("role", "status");
  const test = el("button", "activity-push-test", "Send test notification");
  test.type = "button";
  test.addEventListener("click", sendTest);
  const element = el(
    "div",
    "activity-push-settings",
    on.line,
    note,
    preview.line,
    mentions.line,
    el("p", "activity-push-hint", "Muted chats never notify."),
    test,
  );

  const device = () => server?.devices.find((known) => known.id === id);
  const isOn = () =>
    supported() &&
    Notification.permission === "granted" &&
    Boolean(subscription && device()) &&
    madeWith(subscription, server.key);
  const choices = () => ({
    preview: (device() || server).preview,
    mentions_only: Boolean(device()?.mentions_only),
  });

  function draw() {
    const why = whyNot();
    note.textContent = why || (failed ? "Could not load the notification settings." : "");
    note.hidden = !note.textContent;
    on.input.disabled = busy || !server || why !== "";
    const active = isOn();
    for (const control of [preview.input, mentions.input, test]) control.disabled = busy || !active;
    // Under way, the switch stays where the user put it.
    if (busy) return;
    on.input.checked = active;
    preview.input.checked = Boolean(server) && choices().preview;
    mentions.input.checked = Boolean(server) && choices().mentions_only;
  }

  async function load() {
    const mine = ++asked;
    try {
      const [answer, found] = await Promise.all([api("GET", "/api/push/key"), supported() ? currentSubscription() : null]);
      const foundId = found && (await deviceId(found.endpoint));
      if (mine !== asked) return;
      [server, subscription, id, failed] = [answer, found, foundId, false];
    } catch (error) {
      app.failed(error);
      if (mine !== asked) return;
      [server, failed] = [null, true];
    }
    draw();
  }

  async function write(method, path, body) {
    try {
      return await api(method, path, body);
    } catch (error) {
      doubt = unclear(error);
      throw error;
    }
  }

  const put = (made, wanted) => {
    const { endpoint, keys } = made.toJSON();
    return write("PUT", "/api/push/subscription", { endpoint, keys, ...wanted });
  };

  // `work`, with everything disabled; then what is true now, and `text(error)` of it for a toast.
  async function change(work, text) {
    const held = document.activeElement;
    busy = true;
    doubt = false;
    draw();
    let answer = null;
    let problem = null;
    try {
      answer = await work();
    } catch (error) {
      app.failed(error);
      problem = error;
    }
    await load();
    busy = false;
    draw();
    // A disabled control loses the focus.
    if (document.activeElement === document.body) held?.focus();
    const said = text(answer, problem);
    if (said) toast(said);
  }

  // Nothing to say when `done()` holds now.
  const unless = (done, word) => () =>
    server && done() ? "" : `${!server || doubt ? "Maybe not" : "Not"} ${word}`;

  function turnOn() {
    // First, with nothing awaited before it: an iPhone asks only within the tap.
    const permission = Notification.requestPermission();
    const { key } = server;
    const wanted = choices();
    change(
      async () => {
        if ((await permission) !== "granted") return;
        await navigator.serviceWorker.register("/sw.js", { scope: "/", updateViaCache: "none" });
        const { pushManager } = await navigator.serviceWorker.ready;
        const old = await pushManager.getSubscription();
        if (old && !madeWith(old, key)) await old.unsubscribe();
        const made = await pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key });
        try {
          await put(made, wanted);
        } catch (error) {
          if (!doubt) await made.unsubscribe();
          throw error;
        }
      },
      unless(isOn, "turned on"),
    );
  }

  function turnOff() {
    change(
      async () => {
        // Each on its own: without one of them nothing arrives any more.
        const ends = await Promise.allSettled([
          write("DELETE", "/api/push/subscription", { id }),
          subscription.unsubscribe(),
        ]);
        for (const { reason } of ends) if (reason) app.failed(reason);
      },
      unless(() => !isOn(), "turned off"),
    );
  }

  function save(changed) {
    const wanted = { ...choices(), ...changed };
    const [name] = Object.keys(changed);
    change(() => put(subscription, wanted), unless(() => isOn() && choices()[name] === wanted[name], "saved"));
  }

  function sendTest() {
    change(
      () => write("POST", "/api/push/test", { id }),
      (answer, error) => {
        if (!error) return answer.sent ? "Test notification sent" : "Not sent: this is the demo";
        if (error.status === 404) return "Not sent: turn notifications on again";
        return doubt ? "Maybe sent" : "Not sent";
      },
    );
  }

  // Each time it comes on the screen: the settings page is built once and kept.
  const read = () => {
    if (!busy) load();
  };
  new IntersectionObserver((entries) => {
    if (entries.at(-1).isIntersecting) read();
  }).observe(element);
  draw();
  section = { element, read };
  return element;
}

settings.push({ id: "notifications", title: "Notifications", create: () => guard(createSection) });
// Back from the settings of the browser, say, where the permission changed.
live.push({
  id: "push-settings",
  type: "resync",
  handle: () => section?.element.getClientRects().length > 0 && section.read(),
});

// A tapped notification's address, kept for a reload: a login proxy that sends the page through its
// login brings it back without the part after #. Kept until the page got through to the server
// with it, or went elsewhere.
const OPEN_KEY = "rt.notification-open";
const OPEN_FOR_MS = 120000;
const isAddress = (href) => typeof href === "string" && href.startsWith("#/") && href.length < 2048;

function keep(value) {
  try {
    if (value) sessionStorage.setItem(OPEN_KEY, JSON.stringify(value));
    else sessionStorage.removeItem(OPEN_KEY);
  } catch {
    // Private mode: it opens now, only not after a login.
  }
}

function kept() {
  try {
    const value = JSON.parse(sessionStorage.getItem(OPEN_KEY));
    return value && Date.now() - value.at < OPEN_FOR_MS && isAddress(value.href) ? value : null;
  } catch {
    return null;
  }
}

function openTapped(href) {
  keep({ href, at: Date.now() });
  location.hash = href;
}

navigator.serviceWorker?.addEventListener("message", ({ data }) => {
  if (data?.type === "open" && isAddress(data.href)) openTapped(data.href);
});
window.addEventListener("hashchange", () => {
  if (kept()?.href !== location.hash) keep(null);
});
// The live socket gets past a login proxy only with a login: the chat is open for good. Also when
// the page comes back or connects again.
for (const type of ["connected", "resync"]) live.push({ id: `push-open-${type}`, type, handle: () => keep(null) });

// Before app.js reads the address. A new window of the worker names it in `?open=` as well.
(() => {
  const asked = new URLSearchParams(location.search).get("open");
  const before = kept();
  const target = isAddress(asked) ? asked : before?.href;
  const here = location.hash.replace(/^#\/?$/, "");
  if (here && here !== target) keep(null);
  else if (target) keep({ href: target, at: target === before?.href ? before.at : Date.now() });
  if (asked !== null) history.replaceState(null, "", `/${here || target || ""}`);
  else if (target && !here) location.hash = target;
})();
