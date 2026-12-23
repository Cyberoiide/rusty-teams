// The settings page of settings-more: theme, regional format, the account's chat settings,
// organizations and agents; and the keyboard shortcuts with their list.

// Every file may open #/settings: these answer the calls its sections make.
export function routes(mock) {
  mock.route("GET", "/api/settings/chats", () => ({
    body: { read_receipts: true, message_density: "comfy", enter_key: "send" },
  }));
  mock.route("GET", "/api/orgs", () => ({
    body: {
      orgs: [
        { id: "t-home", name: "Home Org", guest: false, link: "https://teams.microsoft.com/?tenantId=t-home" },
        { id: "t-guest", name: "Guest Org", guest: true, link: "https://teams.microsoft.com/?tenantId=t-guest" },
        { id: "t-odd", name: "Odd Org", guest: true, link: "javascript:alert(1)" },
      ],
    },
  }));
  mock.route("GET", "/api/agent-status", () => ({
    body: { mcp: true, path: "/mcp", read_only: true, chats: true, channels: true, write: false, calendar: true, transcripts: true },
  }));
}

export default async function ({ mock, page, check, quiet, start, openChat }) {
  const ev = page.ev;
  const go = async (hash) => {
    await ev((to) => void (location.hash = to), hash);
    await quiet();
  };
  // The control of the settings row named `label`.
  const FIND = `(label, kind) => [...document.querySelectorAll(".settings-more-row")]
    .find((row) => row.querySelector(".settings-more-label")?.firstChild?.textContent === label)
    ?.querySelector(kind)`;
  const control = (label, code, kind = "select") =>
    ev(`(${code})((${FIND})(${JSON.stringify(label)}, ${JSON.stringify(kind)}))`);
  const choose = (label, value) =>
    control(label, `(node) => { node.value = ${JSON.stringify(value)}; node.dispatchEvent(new Event("change", { bubbles: true })); }`);
  const background = () => ev(() => getComputedStyle(document.documentElement).getPropertyValue("--background").trim());
  const key = (init, target = "window") =>
    ev(
      ([options, on]) => {
        const node = on === "window" ? window : document.querySelector(on);
        node.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...options }));
      },
      [init, target],
    );
  const handlers = () =>
    ev(async () => {
      const { handlers } = await import("/registry.js");
      const at = new Date(2026, 10, 5, 14, 30);
      return [handlers.clock?.(at) ?? null, handlers.date?.(at, "short") ?? null, handlers.date?.(at, "long") ?? null, handlers.firstDay?.() ?? null];
    });

  await start();
  const loaded = mock.take();
  check("nothing of the settings is asked before they open", !loaded.some(({ line }) => line.includes("/api/settings")));
  await go("#/settings");
  const titles = await ev(() => [...document.querySelectorAll(".settings-title")].map((node) => node.textContent));
  check(
    "the sections of every feature, ours first and last",
    titles[0] === "Appearance" && titles[1] === "Chats" && titles.at(-2) === "Organizations" && titles.at(-1) === "Agents" &&
      titles.includes("Notifications") && titles.includes("Custom emoji"),
    titles,
  );

  // Theme, with a dark system.
  await page.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "dark" }] });
  const system = await background();
  await choose("Theme", "light");
  const light = await background();
  check("light is chosen over the system", (await ev(() => document.documentElement.dataset.theme)) === "light" && light !== system, [system, light]);
  await choose("Theme", "dark");
  check("dark is chosen", (await ev(() => [document.documentElement.dataset.theme, localStorage.getItem("settings_more.theme")].join())) === "dark,dark");
  check("dark is the dark palette", (await background()) === system);
  await page.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "light" }] });
  check("and stays dark on a light system", (await background()) === system);
  await choose("Theme", "system");
  check("the system's again", (await ev(() => document.documentElement.dataset.theme)) === undefined && (await background()) === light);

  // Regional format.
  check("automatic keeps the page's own labels", (await handlers()).every((value) => value === null), await handlers());
  await choose("Region", "GB");
  check("a region sets day and month", (await handlers()).join() === "14:30,05/11,Thu, 5 November 2026,1", await handlers());
  await choose("Region", "DE");
  check("a dotted region", (await handlers()).slice(1).join() === "5.11.,Thu, 5. November 2026,1", await handlers());
  await choose("Region", "US");
  check("the United States: 12-hour, month first, Sunday", (await handlers()).join() === "2:30 PM,11/5,Thu, November 5, 2026,0", await handlers());
  await choose("Time format", "24");
  await choose("First day of week", "6");
  check("the clock and first day set on their own", (await handlers()).join() === "14:30,11/5,Thu, November 5, 2026,6", await handlers());
  const labels = await control("Time format", "(node) => [...node.options].map((option) => option.textContent)");
  check("each clock names its example", labels.join() === "Automatic (2:30 PM),24-hour (14:30),12-hour (2:30 PM)", labels);
  await choose("Region", "");
  await choose("Time format", "12");
  check("12-hour without a region", (await handlers()).join() === "2:30 PM,,,6", await handlers());
  await openChat("c1");
  const times = await ev(() => [...document.querySelectorAll(".msg-row .meta > span:last-child")].map((node) => node.textContent).filter(Boolean));
  check("the messages show the chosen clock", times.length > 0 && times.every((time) => /^\d{1,2}:\d\d (AM|PM)$/.test(time)), times.slice(0, 3));
  const listTime = await ev(() => document.querySelector(".chat-row .chat-time")?.textContent);
  check("the chat list too", /(AM|PM)$/.test(listTime || ""), listTime);

  // Wrong stored values fall back, field by field.
  await ev(() => {
    localStorage.setItem("settings_more.theme", "purple");
    localStorage.setItem("settings_more.regional", JSON.stringify({ region: "XX", clock: "12", firstDay: 3 }));
  });
  await start();
  check("a wrong theme follows the system", (await ev(() => document.documentElement.dataset.theme)) === undefined);
  check("a wrong region and day are automatic, the clock stays", (await handlers()).join() === "2:30 PM,,,", await handlers());
  await ev(() => localStorage.setItem("settings_more.regional", "{not json"));
  await start();
  check("unreadable regional settings are automatic", (await handlers()).every((value) => value === null));

  // The account's chat settings: written only on a change of the user's.
  await go("#/settings");
  mock.take();
  await control("Message density", "(node) => { node.focus(); node.blur(); }");
  await quiet();
  check("opening and focusing write nothing", !mock.take().some(({ line }) => line.startsWith("PUT")));
  mock.route("PUT", "/api/settings/chats", ({ body }) => ({
    body: { read_receipts: true, message_density: "comfy", enter_key: "send", ...body },
  }));
  await choose("Message density", "compact");
  await quiet();
  const puts = mock.take().filter(({ line }) => line.startsWith("PUT"));
  check("a change writes that one setting", puts.length === 1 && JSON.stringify(puts[0].body) === '{"message_density":"compact"}', puts);
  check("and shows what the account has", (await control("Message density", "(node) => node.value")) === "compact");
  const refuse = mock.route("PUT", "/api/settings/chats", () => ({ status: 502, body: { error: "teams" } }));
  await control("Read receipts", "(node) => node.click()", "input");
  await quiet();
  const after = [await control("Read receipts", "(node) => node.checked", "input"), await ev(() => document.querySelector(".settings-more-problem").textContent)];
  check("a refused change goes back and says so", after[0] === true && after[1].startsWith("Not saved"), after);
  refuse();

  // Organizations and agents.
  const orgs = await ev(() =>
    [...document.querySelectorAll(".settings-more-row")]
      .filter((row) => /Org/.test(row.textContent))
      .map((row) => {
        const link = row.querySelector("a");
        return [row.querySelector(".settings-more-label").textContent, link ? `${link.href} ${link.target} ${link.rel}` : ""];
      }),
  );
  check(
    "organizations, guests marked, with a Teams link",
    JSON.stringify(orgs) ===
      JSON.stringify([
        ["Home Org", "https://teams.microsoft.com/?tenantId=t-home _blank noopener noreferrer"],
        ["Guest Org (Guest)", "https://teams.microsoft.com/?tenantId=t-guest _blank noopener noreferrer"],
        ["Odd Org (Guest)", ""],
      ]),
    orgs,
  );
  const agents = await ev(() => document.querySelector('.settings-section:last-child').textContent);
  check("agents: MCP on and read only", agents.includes("MCP serverOn, at /mcp on this server") && agents.includes("Off: read only"), agents);

  // Shortcuts.
  await go("#/");
  await key({ key: ".", ctrlKey: true });
  const listed = await ev(() => [...document.querySelectorAll("dialog[open] .settings-more-shortcut-label")].map((node) => node.textContent));
  check("Ctrl+. lists the shortcuts, the chat list's too", listed[0] === "Keyboard shortcuts" && listed.includes("Search"), listed);
  const keys = await ev(() => [...document.querySelectorAll("dialog[open] .settings-more-shortcut")].find((row) => row.textContent.startsWith("Go to next unread")).querySelector(".settings-more-keys").textContent);
  check("with the keys named", keys === "CtrlAltDown", keys);
  await key({ key: ",", ctrlKey: true });
  check("none fires while a dialog is open", (await ev(() => location.hash)) === "#/");
  await ev(() => document.querySelector("dialog[open]").close());
  await key({ key: ",", ctrlKey: true });
  await quiet();
  check("Ctrl+, opens the settings", (await ev(() => location.hash)) === "#/settings");
  await openChat("c1");
  await ev(() => document.querySelector(".composer textarea, .composer [contenteditable]")?.focus());
  await key({ key: ".", ctrlKey: true }, ".composer textarea");
  check("none fires while typing", (await ev(() => document.querySelectorAll("dialog[open]").length)) === 0);
  await ev(() => document.activeElement.blur());
  await key({ key: "ArrowDown", altKey: true });
  await quiet();
  check("Alt+Down opens the next chat", (await ev(() => location.hash)) === "#/chat/c2");
  await key({ key: "ArrowUp", altKey: true });
  await quiet();
  check("Alt+Up the one before", (await ev(() => location.hash)) === "#/chat/c1");

  // A phone.
  await page.size(390, 844, true);
  await page.send("Emulation.setTouchEmulationEnabled", { enabled: true });
  await go("#/settings");
  const fits = await ev(() => [...document.querySelectorAll(".settings-more-row")].every((row) => row.getBoundingClientRect().right <= innerWidth + 1));
  check("the settings fit a phone", fits);
  const menu = await ev(async () => {
    document.querySelector(".own-avatar")?.click();
    await new Promise(requestAnimationFrame);
    return [...document.querySelectorAll(".menu-item")].map((item) => item.textContent);
  });
  check("no shortcut list in the menu of a touch screen", !menu.includes("Keyboard shortcuts"), menu);
}
