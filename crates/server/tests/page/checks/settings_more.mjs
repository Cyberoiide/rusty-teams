// The settings page of settings-more: theme, regional format, the account's chat settings,
// organizations and agents; and the keyboard shortcuts with their list.

// Every file may open #/settings: these answer the calls its sections make.
export function routes(mock) {
  mock.route("GET", "/api/settings/chats", () => ({
    body: { read_receipts: true, message_density: "comfy", enter_key: "send" },
  }));
  mock.route("GET", "/api/signin/email", () => ({ body: { email: "ada@example.test" } }));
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

export default async function ({ mock, page, check, quiet, hold, start, openChat }) {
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
    titles[0] === "Appearance" && titles[1] === "Sign-in" && titles[2] === "Chats" && titles.at(-2) === "Organizations" && titles.at(-1) === "Agents" &&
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

  // The address that Microsoft's sign-in opens with, saved once the box is left.
  await go("#/settings");
  const email = (type) =>
    ev((type) => {
      const box = document.querySelector('input[type="email"]');
      if (type !== null) {
        box.value = type;
        box.dispatchEvent(new Event("change"));
      }
      return box.value;
    }, type);
  check("the sign-in address is shown", (await email(null)) === "ada@example.test");
  let savedEmail = null;
  mock.route("PUT", "/api/signin/email", ({ body }) =>
    body.email.includes("@") ? { body: { email: (savedEmail = body.email.trim()) } } : { status: 400, body: { error: "email" } },
  );
  await email(" grace@example.test ");
  await quiet();
  check("a new one is saved", savedEmail === "grace@example.test" && (await email(null)) === savedEmail, savedEmail);
  await email("grace");
  await quiet();
  check(
    "one that is no address says so",
    await ev(() => [...document.querySelectorAll(".settings-more-problem")].some((node) => node.textContent.includes("not an email address"))),
  );
  await go("#/");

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
  const after = [await control("Read receipts", "(node) => node.checked", "input"), await ev(() => [...document.querySelectorAll(".settings-more-problem")].map((node) => node.textContent).join(""))];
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
  const kept = await ev(() => {
    const event = new KeyboardEvent("keydown", { key: ",", ctrlKey: true, bubbles: true, cancelable: true });
    document.querySelector(".composer-input").dispatchEvent(event);
    return !event.defaultPrevented;
  });
  check("and the key stays the box's", kept);
  await ev(() => document.activeElement.blur());
  await key({ key: "ArrowDown", altKey: true });
  await quiet();
  check("Alt+Down opens the next chat", (await ev(() => location.hash)) === "#/chat/c2");
  await key({ key: "ArrowUp", altKey: true });
  await quiet();
  check("Alt+Up the one before", (await ev(() => location.hash)) === "#/chat/c1");

  // The slash command opens the same list, typing or not.
  await ev(() => {
    const input = document.querySelector(".composer-input");
    input.focus();
    input.value = "/shortcuts";
    input.dispatchEvent(new Event("input"));
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  });
  await quiet();
  const slashed = await ev(() => [...document.querySelectorAll("dialog[open] .settings-more-shortcut-label")].map((node) => node.textContent));
  check("/shortcuts lists every shortcut", slashed.length >= 7 && slashed.includes("Search") && slashed.includes("Next chat"), slashed);
  await ev(() => document.querySelectorAll("dialog[open]").forEach((node) => node.close()));

  // The account's Enter key in the chat box, with real key presses, which make new lines.
  const PATH = "/api/settings/chats";
  const account = (enter_key, more = {}) => ({ body: { read_receipts: true, message_density: "comfy", enter_key, ...more } });
  const sends = () => mock.take().filter(({ line }) => line === "POST /api/chats/c1/messages").length;
  const reads = (calls) => calls.filter(({ line }) => line === `GET ${PATH}`).length;
  const press = async (modifiers = 0, held = 0) => {
    const enter = { key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, modifiers };
    await page.send("Input.dispatchKeyEvent", { type: "keyDown", ...enter, ...(modifiers ? {} : { text: "\r" }) });
    await page.send("Input.dispatchKeyEvent", { type: "keyUp", ...enter });
    await quiet(held);
  };
  // A draft pasted in, with no key pressed before Enter.
  const paste = (text) =>
    ev((value) => {
      const input = document.querySelector(".composer-input");
      input.focus();
      input.value = value;
      input.dispatchEvent(new Event("input"));
    }, text);
  const box = () => ev(() => document.querySelector(".composer-input").value);
  const answerWith = (answer) => mock.route("GET", PATH, () => answer);

  // The default fixture: a fresh "send", read when the chat opens, before anything is typed.
  await start();
  mock.take();
  await openChat("c1");
  check("the chat box reads the account when the chat opens", reads(mock.take()) === 1);
  await paste("hello");
  await press();
  check("a fresh Send the message: Enter sends", sends() === 1);
  for (const [name, init] of [["composing", { isComposing: true }], ["keyCode 229", { keyCode: 229 }]]) {
    await paste("ime");
    await key({ key: "Enter", ...init }, ".composer-input");
    await quiet();
    check(`an IME's Enter (${name}) sends nothing`, sends() === 0 && (await box()) === "ime");
  }

  // The answer is late: the first Enter of a pasted draft makes a line, and then Enter sends.
  const late = hold();
  let undo = mock.route("GET", PATH, () => late.held);
  await start();
  await openChat("c1", 1);
  await paste("half a thought");
  await press(0, 1);
  check("before the account is known, Enter adds a line and sends nothing", sends() === 0 && (await box()) === "half a thought\n", await box());
  late.release(account("send"));
  await quiet();
  await press();
  check("once it says Send the message, Enter sends", sends() === 1);
  undo();

  // A stale answer is no setting, even one that says send; a later fresh one is taken.
  undo = answerWith(account("send", { stale: true }));
  await start();
  await openChat("c1");
  await paste("draft");
  await press();
  check("a stale Send the message: Enter adds a line", sends() === 0 && (await box()) === "draft\n", await box());
  await press(2);
  check("Ctrl+Enter sends", sends() === 1);
  undo();
  mock.take();
  // Focus again until the pause is over. On a slow machine a key above can come after the first
  // pause and read stale once more, which doubles the next pause: wait up to 10 s, not 2.1.
  let reread = 0;
  for (const end = Date.now() + 10000; reread === 0 && Date.now() < end; ) {
    await ev(() => document.querySelector(".composer-input").blur());
    await paste("again");
    await quiet();
    reread = reads(mock.take());
  }
  check("it reads again after a pause", reread === 1, reread);
  await press();
  check("and a fresh answer lets Enter send", sends() === 1);

  // A failed read: Enter adds a line, Ctrl+Enter sends.
  undo = mock.route("GET", PATH, () => ({ status: 502, body: { error: "teams" } }));
  await start();
  await openChat("c1");
  await paste("unsure");
  await press();
  check("a failed read: Enter adds a line", sends() === 0 && (await box()) === "unsure\n", await box());
  await press(2);
  check("and Ctrl+Enter sends", sends() === 1);
  undo();

  // A save of Start a new line, then the late answer of a read started before it: the save stays.
  undo = answerWith(account("send", { stale: true }));
  mock.route("PUT", PATH, ({ body }) => account("send", body));
  await start();
  await openChat("c1");
  undo();
  const old = hold();
  undo = mock.route("GET", PATH, () => old.held);
  await ev(() => void (location.hash = "#/settings"));
  await quiet(1);
  const stale = await ev(() => document.querySelector(".settings-section:nth-child(3)").textContent);
  check("settings never read from Teams say so", stale.includes("Teams could not be reached: last known settings."), stale);
  await choose("When writing a message, press Enter to", "new_line");
  await quiet(1);
  old.release(account("send"));
  await quiet();
  undo();
  await openChat("c1");
  await paste("one");
  await press();
  check("a read older than the save does not undo it", sends() === 0 && (await box()) === "one\n", await box());
  await go("#/settings");
  check("Settings still show the save", (await control("When writing a message, press Enter to", "(node) => node.value")) === "new_line");

  // A read that answers while a change is saved draws no control to take a click that is lost.
  undo();
  await start();
  await openChat("c1");
  const reading = hold();
  const saving = hold();
  const undoRead = mock.route("GET", PATH, () => reading.held);
  const undoSave = mock.route("PUT", PATH, () => saving.held);
  await ev(() => void (location.hash = "#/settings"));
  await quiet(1);
  await choose("Message density", "compact");
  await quiet(2);
  reading.release(account("send"));
  await quiet(1);
  const during = await ev(() =>
    [...document.querySelectorAll(".settings-section:nth-child(3) select, .settings-section:nth-child(3) input")].map((node) => node.disabled),
  );
  check("while a change is saved, every chat control stays disabled", during.length === 3 && during.every(Boolean), during);
  saving.release(account("send", { message_density: "compact" }));
  await quiet();
  const settled = await ev(() =>
    [...document.querySelectorAll(".settings-section:nth-child(3) select, .settings-section:nth-child(3) input")].map((node) => node.disabled),
  );
  check("and usable again once it settled, with the saved value", settled.every((off) => !off) && (await control("Message density", "(node) => node.value")) === "compact", settled);
  undoRead();
  undoSave();

  // Teams signs out: the old account's Enter key and a read under way no longer count.
  const signOut = async () => {
    const undoStatus = mock.route("GET", "/api/status", () => ({ body: { teams_signed_in: false, me: { id: "me", name: "Dana Demo" } } }));
    await ev(async () => {
      const { app } = await import("/registry.js");
      app.failed(Object.assign(new Error("signed out"), { code: "teams not signed in" }));
    });
    await quiet(1);
    undoStatus();
  };
  // Reads after the sign-out wait here, so only what was known before could make Enter send.
  const later = hold();
  await start();
  await openChat("c1");
  let undoLater = mock.route("GET", PATH, () => later.held);
  await signOut();
  await paste("after sign-out");
  await press(0, 1);
  check("after a sign-out, the old Send the message no longer sends", sends() === 0 && (await box()) === "after sign-out\n", await box());
  later.release(account("send"));
  await quiet();
  undoLater();
  const pending = hold();
  const undoPending = mock.route("GET", PATH, () => pending.held);
  await start();
  await openChat("c1", 1);
  await signOut();
  pending.release(account("send"));
  await quiet();
  undoPending();
  const again = hold();
  undoLater = mock.route("GET", PATH, () => again.held);
  await paste("next account");
  await press(0, 1);
  check("nor does a read that began before it", sends() === 0 && (await box()) === "next account\n", await box());
  again.release(account("send"));
  await quiet();
  undoLater();

  // A sign-out severs both reads and saves from the next account's controls.
  const oldRead = hold();
  const stopOldRead = mock.route("GET", PATH, () => oldRead.held);
  await start();
  await openChat("c1", 1);
  await signOut();
  stopOldRead();
  const stopFreshRead = answerWith(account("new_line"));
  await ev(() => void (location.hash = "#/settings"));
  await quiet(1);
  oldRead.release(account("send"));
  await quiet();
  check("Settings reads again rather than waiting for the old login", (await control("When writing a message, press Enter to", "(node) => node?.value")) === "new_line");
  stopFreshRead();

  await start();
  await go("#/settings");
  const oldSave = hold();
  const stopOldSave = mock.route("PUT", PATH, () => oldSave.held);
  await choose("Message density", "compact");
  await quiet(1);
  await signOut();
  oldSave.release(account("send", { message_density: "compact" }));
  await quiet();
  stopOldSave();
  check("a save from a signed-out account leaves no stale controls", await ev(() => {
    const chats = document.querySelector(".settings-section:nth-child(3)");
    return !chats.querySelector("select, input") && chats.textContent.includes("The chat settings could not be read.");
  }));

  // The first day of the week reaches the calendar's month.
  mock.route("GET", "/api/calendar", () => ({ body: { events: [] } }));
  await go("#/settings");
  await choose("First day of week", "0");
  await go("#/calendar");
  await ev(() => document.querySelector(".calendar-button[aria-haspopup]").click());
  await ev(() => [...document.querySelectorAll(".menu-item")].find((item) => item.textContent === "Month").click());
  await quiet();
  const names = await ev(() => [...document.querySelectorAll(".calendar-month-name")].map((node) => node.textContent));
  check("a month starting on Sunday", names.join() === "Sun,Mon,Tue,Wed,Thu,Fri,Sat", names);
  await choose("First day of week", "");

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
  await start();
  mock.take();
  await openChat("c1");
  check("a touch screen reads nothing for the Enter key", reads(mock.take()) === 0);
  await paste("on a phone");
  await press();
  check("and Return there makes a line, as the box does", sends() === 0 && (await box()) === "on a phone\n", await box());
}
