// Shows the notifications the server pushes, and opens the app where one leads. It only does that:
// it answers no request and keeps no file, so an expired login can never end up in a cache.

const ICON = "/icon.png";
const text = (value, fallback) => (typeof value === "string" && value ? value : fallback);

function read(data) {
  try {
    return data.json() || {};
  } catch {
    // Missing or broken: a push that shows nothing costs the app its permission.
    return {};
  }
}

// The app on the screen plays its own sound (features/notify_sounds).
async function appOnScreen() {
  try {
    const all = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
    return all.some((client) => new URL(client.url).pathname === "/" && client.visibilityState === "visible");
  } catch {
    return false;
  }
}

self.addEventListener("push", (event) => {
  const payload = read(event.data);
  const work = [
    appOnScreen().then((silent) =>
      self.registration.showNotification(text(payload.title, "Rusty Teams"), {
        body: text(payload.body, "New message"),
        icon: ICON,
        // The same tag again replaces the notification without a sound.
        tag: text(payload.tag, undefined),
        data: { href: payload.href },
        silent,
      }),
    ),
  ];
  if (typeof payload.badge === "number" && self.navigator.setAppBadge) {
    work.push(self.navigator.setAppBadge(payload.badge).catch(() => {}));
  }
  event.waitUntil(Promise.all(work));
});

async function open(href) {
  try {
    const all = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
    const pages = all.filter((client) => new URL(client.url).pathname === "/");
    const page =
      pages.find((client) => client.focused) || pages.find((client) => client.visibilityState === "visible") || pages[0];
    if (page) {
      await page.focus();
      page.postMessage({ type: "open", href });
      return;
    }
  } catch {
    // It cannot be focused: a new window then.
  }
  // The query too: a login proxy in between drops the part after #.
  await self.clients.openWindow(`/?open=${encodeURIComponent(href)}${href}`);
}

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const href = event.notification.data?.href;
  event.waitUntil(open(typeof href === "string" && href.startsWith("#/") ? href : "#/"));
});
