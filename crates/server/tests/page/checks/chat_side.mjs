// What sits beside a chat (web/features/chat_side): the Shared and Recap tabs, the pinned banner,
// the details panel with a person's card, and Copilot, over invented chats. Opening any of them
// only reads; a write goes once per tap.
import { chat, text } from "../mock.mjs";

const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGPIquoCAALAAW+sHdzgAAAAAElFTkSuQmCC",
  "base64",
);
const DAY_MS = 86400000;
const ago = (days) => new Date(Date.now() - days * DAY_MS).toISOString();

// Every open chat asks for its pins.
export function routes(mock) {
  mock.route("GET", /^\/api\/chats\/([^/]+)\/pins$/, () => ({ body: { pins: [] } }));
}

export default async function ({ mock, page, check, quiet, hold, start, openChat, count }) {
  mock.chats.mt = chat("mt", "Weekly sync", (i) => text(`sync ${i}`), { kind: "meeting" });
  let pins = [
    { id: "m110", author: "Ann Other", preview: "The plan is here", at: ago(1) },
    { id: "m100", author: null, preview: null, at: ago(2) },
  ];
  mock.route("GET", "/api/chats/c1/pins", () => ({ body: { pins } }));
  mock.route("GET", "/api/chats/c2/pins", () => ({ status: 503, body: { error: "teams not signed in" } }));
  mock.route("DELETE", /^\/api\/chats\/c1\/messages\/([^/]+)\/pin$/, ({ params }) => {
    pins = pins.filter((pin) => pin.id !== params[0]);
    return { status: 204 };
  });
  mock.route("GET", "/api/chats/c1/shared", () => ({
    body: {
      files: [{ name: "plan.docx", kind: "word", size: 2048, url: "https://example.com/plan.docx", message_id: "m115", at: ago(0), author: "Ann Other" }],
      links: [{ url: "https://example.org/notes", message_id: "m116", at: ago(10), author: "Dana Demo" }],
      pictures: [{ src: "/api/chats/c1/messages/m117/images/i1", width: 1, height: 1, message_id: "m117", at: ago(1), author: "Ann Other" }],
    },
  }));
  mock.route("GET", /^\/api\/chats\/c1\/messages\/m117\/images\/i1$/, () => ({ headers: { "content-type": "image/png" }, body: PNG }));
  mock.route("GET", "/api/chats/c1/members", () => ({
    body: { group: false, members: [{ id: "me", name: "Dana Demo", me: true }, { id: "u1", name: "Ann Other", me: false }] },
  }));
  mock.route("GET", "/api/people/u1/profile", () => ({
    body: {
      id: "u1",
      name: "Ann Other",
      title: "Gardener",
      department: "Plants",
      company: "Example Co",
      office: null,
      email: "ann@example.com",
      phones: ["+1 555 0100"],
      mobile: null,
      manager: { id: "u9", name: "Max Manager", title: "Head" },
      reports: 3,
      time_zone: "Europe/Berlin",
      availability: "busy",
      status_note: "In the greenhouse",
      out_of_office: "",
    },
  }));
  mock.route("GET", "/api/people/u9/profile", () => ({ body: { id: "u9", name: "Max Manager", reports: 1, manager: null } }));
  mock.route("PATCH", "/api/chats/c1", ({ body }) => {
    mock.chats.c1.row = { ...mock.chats.c1.row, ...body };
    return { status: 204 };
  });
  mock.route("GET", "/api/chats/mt/recaps", () => ({
    body: {
      recaps: [
        { id: "r1", started_at: ago(1), duration: 900, name: "Weekly sync", audio_only: false },
        { id: "r2", started_at: ago(8), duration: 1800, name: "Weekly sync", audio_only: true },
      ],
    },
  }));
  const recap = (id, more) => ({ id, started_at: ago(1), duration: 900, name: "Weekly sync", audio_only: false, expires_in_days: 12, ...more });
  mock.route("GET", "/api/chats/mt/recaps/r1", () => ({
    body: recap("r1", {
      recording_url: "https://example.com/recording",
      transcript_problem: null,
      transcript: [
        { speaker: "Ann Other", start: 5, text: "Good morning" },
        { speaker: "Dana Demo", start: 65, text: "The Budget is fine, budget twice" },
        { speaker: "Ann Other", start: 125, text: "Next week then" },
      ],
    }),
  }));
  mock.route("GET", "/api/chats/mt/recaps/r2", () => ({
    body: recap("r2", { recording_url: null, transcript: null, transcript_problem: "no access" }),
  }));
  let answer = () => ({ body: { text: "Two decisions:\n- ship it" } });
  mock.route("POST", "/api/chats/c1/copilot", (call) => answer(call));

  const seen = (selector) =>
    page.ev((to) => [...document.querySelectorAll(to)].some((node) => node.getClientRects().length > 0), selector);
  const textOf = (selector) => page.ev((to) => document.querySelector(to)?.textContent ?? null, selector);
  const click = async (selector) => {
    await page.ev((to) => document.querySelector(to).click(), selector);
    await quiet();
  };
  const tab = async (label) => {
    await page.ev((name) => [...document.querySelectorAll(".tab")].find((node) => node.textContent === name).click(), label);
    await quiet();
  };
  const tabs = () => page.ev(() => [...document.querySelectorAll(".tab")].map((node) => node.textContent).join());
  // Only reads, and the chat is not marked read.
  const onlyReads = (calls) => calls.every(({ line }) => line.startsWith("GET ")) && !calls.some(({ line }) => line.endsWith("/read"));

  await start();
  await openChat("c1");
  check("a chat that is no meeting has no Recap", (await tabs()) === "Chat,Shared");

  // Pinned banner.
  const banner = await page.ev(() => {
    window.strip = document.querySelector(".chat-side-pins");
    window.pinBanner = strip.querySelector(".chat-side-pin-banner");
    return [strip.hidden, strip.querySelector(".chat-side-pin-author")?.textContent, strip.querySelector(".chat-side-pin-position")?.textContent];
  });
  check("the banner shows the newest pin, 1 of 2", banner.join() === "false,Ann Other,1 of 2", banner);
  mock.take();
  mock.tell({ type: "changed", chat: null });
  await quiet();
  let calls = mock.take();
  const kept = await page.ev(() => pinBanner.isConnected && document.querySelector(".chat-side-pins") === strip);
  check("a list refresh keeps the banner's node and asks for no pins", kept && count(calls, "GET /api/chats/c1/pins") === 0, calls);
  await page.ev(() => document.querySelectorAll(".chat-side-pin-step")[1].click());
  check("the arrow shows the next, without author", (await textOf(".chat-side-pin-preview")) === "Pinned message" && !(await seen(".chat-side-pins .chat-side-pin-author")) && (await textOf(".chat-side-pin-position")) === "2 of 2");
  await page.ev(() => document.querySelector(".chat-side-pin-open").click());
  const revealed = await page.until(() => document.querySelector(".msg-row.revealed")?.textContent.includes("message 100"));
  check("a tap on the banner opens the pinned message", revealed);
  pins = [{ id: "m90", author: "Ann Other", preview: "Newer", at: ago(0) }, ...pins];
  mock.tell({ type: "pins", data: { chat: "c1" } });
  await quiet();
  check("a live pins event fetches them again", (await textOf(".chat-side-pin-position"))?.endsWith("of 3") && (await page.ev(() => document.querySelector(".chat-side-pins") === strip)));
  mock.take();
  await page.ev(() => {
    const button = document.querySelector(".chat-side-pin-unpin");
    button.click();
    button.click();
  });
  await quiet();
  calls = mock.take().filter(({ line }) => line.startsWith("DELETE"));
  check("a double click on × unpins once", calls.length === 1 && pins.length === 2, calls);

  // Shared tab.
  mock.take();
  await tab("Shared");
  calls = mock.take();
  const shared = await page.ev(() => {
    const pane = document.querySelector(".chat-side-shared");
    return [
      pane.querySelectorAll(".message-content-file").length,
      pane.querySelector(".chat-side-link-domain")?.textContent,
      pane.querySelectorAll("[data-gallery] img.inline-image").length,
      [...pane.querySelectorAll(".chat-side-group-title")].map((node) => node.textContent).join("/"),
      pane.querySelector(".chat-side-link").rel,
    ];
  });
  check("Shared lists a file, a link and a picture", shared.join() === "1,example.org,1,This week/Earlier,noopener noreferrer", shared);
  check("opening Shared only reads and marks nothing read", onlyReads(calls) && count(calls, "GET /api/chats/c1/shared") === 1, calls);
  await page.ev(() => [...document.querySelectorAll(".chat-side-pill")].find((node) => node.textContent === "Links").click());
  check("the Links pill shows the links only", (await page.ev(() => document.querySelectorAll(".chat-side-shared .chat-side-item").length)) === 1 && !(await seen(".chat-side-shared .message-content-file")));
  await page.ev(() => [...document.querySelectorAll(".chat-side-pill")].find((node) => node.textContent === "Pictures").click());
  await page.ev(() => document.querySelector(".chat-side-picture-open").click());
  check("a picture opens the viewer", await page.until(() => document.querySelector("dialog.message-content-viewer[open]") !== null));
  await page.ev(() => document.querySelector(".message-content-viewer-close").click());
  await page.ev(() => [...document.querySelectorAll(".chat-side-pill")].find((node) => node.textContent === "All").click());
  await page.ev(() => document.querySelector(".chat-side-item .chat-side-meta").click());
  await quiet();
  check("the author and time go to the message, back in the chat", (await textOf(".tab.active")) === "Chat" && !(await seen(".chat-side-shared")));

  // Details panel and a person's card.
  mock.take();
  await click('.header-action[aria-label="Open chat details"]');
  calls = mock.take();
  const details = await page.ev(() => {
    const panel = document.querySelector(".islands > .chat-side-details");
    const conversation = document.querySelector(".conversation").getBoundingClientRect();
    return [
      panel.querySelector(".chat-side-panel-title").textContent,
      panel.querySelector(".chat-side-section-title").textContent,
      [...panel.querySelectorAll(".chat-side-person-name")].map((node) => node.textContent).join("/"),
      panel.querySelectorAll(".chat-side-pin-row").length,
      panel.querySelectorAll(".message-content-file").length,
      panel.querySelector(".chat-side-mute").textContent,
      Math.round(panel.getBoundingClientRect().left) >= Math.round(conversation.right),
      Math.round(panel.getBoundingClientRect().width),
    ];
  });
  check("the details list people, pins, files and Mute beside the chat", details.join() === "In this chat,People (2),You/Ann Other,2,1,Mute,true,320", details);
  check("opening the details only reads and marks nothing read", onlyReads(calls), calls);
  await page.ev(() => [...document.querySelectorAll("button.chat-side-person")].find((node) => node.querySelector(".chat-side-person-name").textContent === "Ann Other").click());
  await quiet();
  const card = await page.ev(() => {
    const node = document.querySelector("dialog.popup .chat-side-profile");
    return node && [
      node.querySelector(".chat-side-profile-name").textContent,
      node.querySelector(".chat-side-profile-away").textContent,
      node.querySelector('a[href^="mailto:"]').textContent,
      node.querySelector('a[href^="tel:"]').getAttribute("href"),
      node.textContent.includes("Copy email") && node.textContent.includes("3 direct reports") && node.textContent.includes("Busy"),
    ];
  });
  check("a tap on a person opens their card", card?.join() === "Ann Other,Out of office,ann@example.com,tel:+15550100,true", card);
  await page.ev(() => [...document.querySelectorAll("dialog.popup button.chat-side-person")].find((node) => node.textContent.includes("Max Manager")).click());
  await quiet();
  const manager = await page.ev(() => [...document.querySelectorAll("dialog.popup .chat-side-profile")].map((node) => node.textContent));
  check("the manager opens their own card", manager.length === 1 && manager[0].includes("1 direct report"), manager);
  await page.ev(() => document.querySelector("dialog.popup").close());
  mock.take();
  await page.ev(() => {
    const mute = document.querySelector(".chat-side-mute");
    mute.click();
    mute.click();
  });
  await quiet();
  calls = mock.take().filter(({ line }) => line === "PATCH /api/chats/c1");
  check("Mute mutes once, and then says Unmute", calls.length === 1 && calls[0].body.muted === true && (await textOf(".chat-side-mute")) === "Unmute", calls);

  // Copilot.
  await click('.header-action[aria-label="Open Copilot"]');
  calls = mock.take();
  check("Copilot opens in place of the details and asks nothing", (await seen(".chat-side-copilot")) && !(await seen(".chat-side-details")) && count(calls, "POST /api/chats/c1/copilot") === 0, calls);
  await page.ev(() => {
    const input = document.querySelector(".chat-side-copilot-input");
    input.focus();
    input.value = "who";
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await quiet();
  check("typing sends nothing", count(mock.take(), "POST /api/chats/c1/copilot") === 0);
  const { held, release } = hold();
  answer = () => held;
  await page.ev(() => {
    const chip = document.querySelector(".chat-side-copilot-suggestion");
    chip.click();
    chip.click();
  });
  await quiet(1);
  const waiting = await page.ev(() => [document.querySelector(".chat-side-copilot-reading")?.textContent, document.querySelector(".chat-side-copilot-send").disabled]);
  check("while it reads, Send waits", waiting.join() === "Copilot is reading the chat ...,true", waiting);
  release({ body: { text: "Two decisions:\n- ship it" } });
  await quiet();
  calls = mock.take().filter(({ line }) => line === "POST /api/chats/c1/copilot");
  const said = await page.ev(() => [document.querySelector(".chat-side-copilot-prompt").textContent, document.querySelector(".chat-side-copilot-answer").textContent]);
  check("a double click on a suggestion asks once and shows the answer", calls.length === 1 && calls[0].body.prompt === "What decisions were made?" && said[1] === "Two decisions:\n- ship it", [calls, said]);
  answer = () => ({ status: 502, headers: { "content-type": "text/html" }, body: "<html>Bad gateway</html>" });
  await page.ev(() => {
    const send = document.querySelector(".chat-side-copilot-send");
    send.click();
    send.click();
  });
  await quiet();
  calls = mock.take().filter(({ line }) => line === "POST /api/chats/c1/copilot");
  const unclear = await textOf(".chat-side-copilot-problem");
  check("a 502 without our code is unclear, not failed", calls.length === 1 && unclear === "Copilot could not answer:No answer from the server. Try again.", [calls, unclear]);
  const enterInBox = (more) =>
    page.ev((extra) => {
      const input = document.querySelector(".chat-side-copilot-input");
      input.value = "Not yet";
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true, ...extra }));
    }, more);
  mock.take();
  await enterInBox({ isComposing: true });
  await enterInBox({ keyCode: 229 });
  await quiet();
  check("the Enter of an IME asks Copilot nothing", count(mock.take(), "POST /api/chats/c1/copilot") === 0);
  await page.send("Emulation.setTouchEmulationEnabled", { enabled: true });
  const coarse = await page.ev(() => matchMedia("(pointer: coarse)").matches);
  await enterInBox({});
  await quiet();
  check("on a touch screen Return asks nothing", coarse && count(mock.take(), "POST /api/chats/c1/copilot") === 0, coarse);
  await page.send("Emulation.setTouchEmulationEnabled", { enabled: false });
  answer = () => ({ status: 403, body: { error: "copilot off" } });
  await page.ev(() => {
    const input = document.querySelector(".chat-side-copilot-input");
    input.value = "And now?";
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  });
  await quiet();
  const off = [await seen(".chat-side-copilot"), await seen('.header-action[aria-label="Open Copilot"]'), await textOf(".toast")];
  check("Copilot off closes it and hides its button", off.join() === "false,false,Copilot is not available for this account.", off);

  // A phone: the details fill the screen, the back arrow closes them.
  await page.size(390, 844, true);
  await quiet();
  await click('.header-action[aria-label="Open chat details"]');
  const phone = await page.ev(() => {
    const box = document.querySelector(".chat-side-details").getBoundingClientRect();
    const back = document.querySelector(".chat-side-details .chat-side-panel-back");
    return [Math.round(box.left), Math.round(box.top), Math.round(box.width), Math.round(box.height), back.getClientRects().length > 0, back.getAttribute("aria-label")];
  });
  check("on a phone the details fill the screen with a back arrow", phone.join() === "0,0,390,844,true,Back", phone);
  await quiet();
  mock.take();
  mock.arrive("c1");
  await quiet();
  const reads = () => mock.take().filter(({ line }) => line === "POST /api/chats/c1/read").length;
  check("a message that arrives under the phone panel is not marked read", reads() === 0);
  await click(".chat-side-details .chat-side-panel-back");
  check("the back arrow closes them", !(await seen(".chat-side-details")) && (await seen(".conversation")));
  await quiet();
  check("and then the chat is read once", reads() === 1);
  // Marked unread, a phone panel open, then another chat: that one is read, the first stays unread.
  mock.route("POST", /^\/api\/chats\/c1\/messages\/[^/]+\/unread$/, () => ({ status: 200, body: {} }));
  await page.size(1440, 900);
  await quiet();
  await page.ev(() => {
    const rows = [...document.querySelectorAll(".msg-row")].filter((row) => row.querySelector(".others"));
    rows[rows.length - 1].querySelector(".message-tools button:last-child").click();
  });
  await quiet();
  await page.ev(() => [...document.querySelectorAll(".menu .menu-item")].find((line) => line.textContent === "Mark as unread").click());
  await quiet();
  await page.size(390, 844, true);
  await quiet();
  await click('.header-action[aria-label="Open chat details"]');
  mock.take();
  await openChat("c2");
  await quiet();
  const after = mock.take();
  check(
    "a chat opened from under a phone panel is read, the one marked unread stays so",
    !(await seen(".chat-side-panel")) && count(after, "POST /api/chats/c2/read") === 1 && count(after, "POST /api/chats/c1/read") === 0,
    after,
  );
  await openChat("c1");
  await page.size(1440, 900);
  await quiet();

  // Another chat closes the panel; signed out of Teams there is no banner.
  await click('.header-action[aria-label="Open chat details"]');
  await openChat("c2");
  check("another chat closes the details and has no banner on a 503", !(await seen(".chat-side-panel")) && (await page.ev(() => document.querySelector(".chat-side-pins").hidden)));

  // Recap of a meeting chat.
  await openChat("mt");
  check("a meeting chat has a Recap tab", (await tabs()) === "Chat,Shared,Recap");
  mock.take();
  await tab("Recap");
  const list = await page.ev(() => [...document.querySelectorAll(".chat-side-recap-row")].map((node) => node.textContent));
  check("Recap lists the occurrences", list.length === 2 && list[0].includes("Weekly sync") && list[0].includes("15 min") && list[1].includes("30 min"), list);
  await click(".chat-side-recap-row");
  const opened = await page.ev(() => {
    const link = document.querySelector(".chat-side-recording");
    return [document.querySelectorAll(".chat-side-line").length, link.href, link.target, link.rel, document.querySelector(".chat-side-line-time").textContent];
  });
  check("one recap shows its recording link and transcript", opened.join() === "3,https://example.com/recording,_blank,noopener noreferrer,00:05", opened);
  const search = (typed) =>
    page.ev((value) => {
      const input = document.querySelector(".chat-side-search");
      input.value = value;
      input.dispatchEvent(new Event("input", { bubbles: true }));
      return [document.querySelectorAll(".chat-side-line").length, [...document.querySelectorAll(".chat-side-mark")].map((node) => node.textContent).join("/"), document.querySelector(".chat-side-transcript").textContent];
    }, typed);
  const found = await search("BUDGET");
  check("the search keeps the matching lines and marks the matches", found[0] === 1 && found[1] === "Budget/budget", found);
  check("and says when none match", (await search("zzz"))[2] === "No lines match.");
  const stored = await page.ev(() => JSON.stringify({ ...localStorage, ...sessionStorage }) + location.href);
  check("the transcript is kept nowhere but on the screen", !stored.includes("Budget") && !stored.includes("morning"));
  await quiet();
  mock.take();
  await click(".chat-side-recap-back");
  await quiet();
  const back = mock.take();
  check("Back shows the list drawn before", onlyReads(back) && !back.some(({ line }) => line === "GET /api/chats/mt/recaps"), back);
  await page.ev(() => document.querySelectorAll(".chat-side-recap-row")[1].click());
  await quiet();
  check("a transcript without access says so", (await page.ev(() => document.querySelector(".chat-side-recap").textContent)).includes("Transcript not available: no access"));
  check("opening recaps only reads", onlyReads(mock.take()));
  await tab("Chat");
  check("leaving the tab drops the transcript", !(await page.ev(() => document.body.textContent.includes("Next week then"))));

  // Phone panels again, on a new page that still has Copilot.
  await start();
  await page.size(390, 844, true);
  await openChat("c1");
  await quiet();
  const readsOf = (calls) => count(calls, "POST /api/chats/c1/read");
  mock.take();
  await click('.header-action[aria-label="Open chat details"]');
  await click(".chat-side-panel .chat-side-panel-back");
  check("a phone panel closed with nothing new reads nothing", readsOf(mock.take()) === 0);
  await click('.header-action[aria-label="Open chat details"]');
  mock.arrive("c1");
  await quiet();
  await click('.header-action[aria-label="Open Copilot"]');
  const between = [await seen(".chat-side-copilot"), readsOf(mock.take())];
  await click(".chat-side-panel .chat-side-panel-back");
  const closed = readsOf(mock.take());
  check("from one phone panel to the next the chat stays unread, then is read once", between.join() === "true,0" && closed === 1, [between, closed]);
  await click('.header-action[aria-label="Open chat details"]');
  mock.arrive("c1");
  await quiet();
  await click('.chat-side-panel .chat-side-see-all[title="See all shared files"]');
  const shown = [await textOf(".tab.active"), await seen(".chat-side-panel"), await seen(".chat-side-shared"), readsOf(mock.take())];
  await tab("Chat");
  const back2 = readsOf(mock.take());
  check("See all on a phone shows Shared in place of the panel, and the chat is read once it shows", shown.join() === "Shared,false,true,0" && back2 === 1, [shown, back2]);
}
