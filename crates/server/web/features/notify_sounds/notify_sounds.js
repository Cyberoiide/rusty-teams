// Sounds and a banner for notifications while the app is open. The server decides what notifies
// and tells it as `notify`; this page only plays it, once per id, and not for the chat on the screen.
import { api } from "../../api.js";
import { chatHref, el, icon } from "../../dom.js";
import { app, guard, live, settings } from "../../registry.js";
import { settingsSection } from "./settings.js";
import { PATH, forget, ring } from "./sound.js";

const BANNER_MS = 6000;
// Ids kept to tell a repeat: far more than ever arrive at once.
const SEEN_MAX = 1000;

const seen = new Set();
let banner = null;
let bannerTimer = null;
let wanted = null;
let asking = false;

const visible = () => document.visibilityState === "visible";

function onScreen(chat) {
  if (!chat || !visible() || app.conversation?.current() !== chat) return false;
  const href = chatHref(chat);
  return location.hash === href || location.hash.startsWith(`${href}/`);
}

// With a push subscription the system notification plays the sound of a hidden page.
async function pushes() {
  try {
    if (!("Notification" in window) || Notification.permission !== "granted") return false;
    const registration = await navigator.serviceWorker?.getRegistration("/");
    return Boolean(await registration?.pushManager?.getSubscription());
  } catch {
    return false;
  }
}

function closeBanner() {
  clearTimeout(bannerTimer);
  banner?.remove();
  banner = null;
}

// The card of the desktop app's toasts (crates/app/src/notify/toast.rs).
function showBanner(item) {
  closeBanner();
  const lines = [
    el("span", "notify-sounds-title", item.title || "Rusty Teams"),
    item.body ? el("span", "notify-sounds-body", item.body) : null,
  ];
  const opens = typeof item.href === "string" && item.href.startsWith("#/");
  const text = el(opens ? "a" : "span", "notify-sounds-open", ...lines);
  if (opens) text.href = item.href;
  text.addEventListener("click", closeBanner);
  const close = el("button", "notify-sounds-close", icon("close", 16));
  close.type = "button";
  close.title = "Close";
  close.setAttribute("aria-label", "Close notification");
  close.addEventListener("click", closeBanner);
  banner = el("div", item.kind === "mention" ? "notify-sounds-banner mention" : "notify-sounds-banner", text, close);
  banner.setAttribute("role", item.kind === "urgent" ? "alert" : "status");
  document.body.append(banner);
  // Above an open dialog, as the toasts of ui.js.
  banner.popover = "manual";
  banner.showPopover?.();
  bannerTimer = setTimeout(closeBanner, BANNER_MS);
}

// The text comes from the server's list, never with the event. A burst asks once or twice and
// shows its newest.
async function askBanner(id) {
  wanted = id;
  if (asking) return;
  asking = true;
  try {
    let asked;
    do {
      asked = wanted;
      const { items } = await api("GET", `${PATH}/recent`);
      const item = items.find((one) => one.id === wanted);
      if (!item) continue;
      wanted = null;
      if (visible() && !onScreen(item.chat)) showBanner(item);
    } while (wanted && wanted !== asked);
  } catch (error) {
    app.failed(error);
  }
  asking = false;
}

async function notify(data) {
  const { id, kind, chat } = data || {};
  if (typeof id !== "string" || seen.has(id)) return;
  seen.add(id);
  if (seen.size > SEEN_MAX) seen.delete(seen.values().next().value);
  if (onScreen(chat)) return;
  // The server mutes these already; the list's word is a second guard. A call rings from a muted
  // chat, as in Teams.
  const muted = kind !== "call" && Boolean(chat && app.chat?.(chat)?.muted);
  if (visible()) {
    if (!muted) ring(kind);
    askBanner(id);
  } else if (!muted && !(await pushes())) {
    ring(kind);
  }
}

settings.push({ id: "notify-sounds", title: "Sounds", create: () => guard(settingsSection) });
live.push(
  { id: "notify-sounds", type: "notify", handle: ({ data }) => notify(data) },
  { id: "notify-sounds-resync", type: "resync", handle: forget },
);
