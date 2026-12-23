// The chat list feature (features/chat_list/, sidebar.js): menus, dialogs, search, quick views,
// presence and own status, over invented chats. Nothing reaches others without its button.
import { chat, text } from "../mock.mjs";

const OWN = { availability: "Available", activity: null, forced: false, note: null };

// Calls the page makes once the feature is loaded, in every check file.
export function routes(mock) {
  mock.route("GET", "/api/presence", () => ({ body: {} }));
  mock.route("GET", "/api/status/own", () => ({ body: OWN }));
}

export default async function ({ mock, page, check, quiet: settle, hold, start, count }) {
  // Calls a check holds back on purpose, for every wait of the helpers below.
  let holding = 0;
  const quiet = (held = 0) => settle(Math.max(held, holding));
  mock.chats.c1.row = { partner: "u1", importance: "urgent", unread_count: 120, member_count: 2 };
  mock.chats.g1 = chat("g1", "Garden Group", (i) => text(`garden ${i}`), {
    kind: "group",
    member_count: 4,
    members: [{ id: "u2", name: "Gus Green" }, { id: "u3", name: "Hal Hill" }],
  });
  mock.chats.m1 = chat("m1", "Weekly sync", (i) => text(`sync ${i}`), { kind: "meeting", member_count: 5 });
  let more = true;
  const row = ({ id, title, unread, at, messages, row }) => ({
    id,
    title,
    kind: "oneOnOne",
    at: at || messages.at(-1).at,
    preview: "hi",
    preview_sender: null,
    own_preview: false,
    unread,
    muted: false,
    members: [{ id: "u1", name: title }],
    picture: null,
    partner: null,
    ...row,
  });
  mock.route("GET", "/api/sidebar", () => {
    const rows = Object.values(mock.chats).map(row);
    const sections = [
      { id: "fav", title: "Favorites", kind: "favorites", chats: [] },
      { id: "f1", title: "Projects", kind: "folder", chats: rows.filter((one) => one.id === "g1") },
      { id: "others", title: "Other chats", kind: "others", more, chats: rows.filter((one) => one.id !== "g1") },
    ];
    return { body: { sections } };
  });
  mock.route("GET", "/api/chats/older", () => {
    more = false;
    return { body: { loaded: 0, more: false } };
  });
  mock.route("GET", "/api/presence", () => ({ body: { u1: "busy", me: "available" } }));
  for (const method of ["PATCH", "DELETE"]) mock.route(method, /^\/api\/chats\/([^/]+)$/, () => ({ status: 204 }));
  mock.route("DELETE", /^\/api\/chats\/([^/]+)\/members\/([^/]+)$/, () => ({ status: 204 }));
  mock.route("POST", /^\/api\/chats\/([^/]+)\/members$/, ({ params }) => ({ status: 201, body: { id: params[0] } }));
  mock.route("GET", /^\/api\/chats\/([^/]+)\/members$/, () => ({
    body: {
      group: true,
      members: [
        { id: "me", name: "Dana Demo", me: true },
        { id: "u2", name: "Gus Green", me: false },
        { id: "u3", name: "Hal Hill", me: false },
      ],
    },
  }));
  mock.route("POST", "/api/chats", () => ({ status: 201, body: { id: "c2" } }));
  for (const method of ["POST", "PATCH", "PUT", "DELETE"]) mock.route(method, /^\/api\/folders(\/.*)?$/, () => ({ status: 204 }));
  mock.route("PUT", "/api/status/own", () => ({ status: 204 }));
  const PEOPLE = [
    { id: "p1", name: "Pat Person", mail: "pat@example.com", title: null },
    { id: "p2", name: "Quinn Quill", mail: null, title: "Tester" },
  ];
  mock.route("GET", "/api/people", ({ url }) => {
    const q = url.searchParams.get("q").toLowerCase();
    return { body: { people: PEOPLE.filter((person) => person.name.toLowerCase().includes(q)) } };
  });
  mock.route("GET", "/api/search", () => ({
    body: {
      chats: [row(mock.chats.c1)],
      people: [PEOPLE[0]],
      messages: [
        {
          chat_id: "c2",
          chat_title: "Ben Sample",
          message_id: "m5",
          sender: "Ben Sample",
          at: mock.chats.c2.messages[5].at,
          snippet: [
            { text: "the ", hit: false },
            { text: "plan", hit: true },
          ],
        },
      ],
    },
  }));
  const item = { chat_id: "c1", message_id: "m3", author: "Ann Other", author_id: "u1", place: "Ann Other", at: mock.chats.c1.messages[3].at, preview: "keep this" };
  mock.route("GET", "/api/saved", () => ({ body: { saved: [item], left_out: 3 } }));
  mock.route("GET", "/api/mentions", () => ({ body: { mentions: [], left_out: 0 } }));

  // In the page: the dialog on top, rows, menus.
  const ev = (code, ...values) => page.ev(code, ...values);
  const rowOf = (id) => `a.chat-row[href="#/chat/${id}"]`;
  const menuOf = (id) =>
    ev((selector) => {
      document.querySelector(selector).dispatchEvent(new PointerEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 120, clientY: 120 }));
    }, rowOf(id));
  const labels = () => ev(() => [...document.querySelectorAll("dialog[open] .menu-label")].map((node) => node.textContent));
  const pick = async (label) => {
    await ev((wanted) => [...document.querySelectorAll("dialog[open] .menu-item")].find((node) => node.textContent === wanted).click(), label);
    await quiet();
  };
  const press = async (label) => {
    await ev((wanted) => [...[...document.querySelectorAll("dialog[open]")].at(-1).querySelectorAll("button")].find((node) => node.textContent === wanted).click(), label);
    await quiet();
  };
  const top = (selector) => ev((wanted) => [...document.querySelectorAll("dialog[open]")].at(-1)?.querySelector(wanted)?.textContent ?? null, selector);
  const type = async (selector, value, held = 0) => {
    await ev(
      (wanted, typed) => {
        const input = [...document.querySelectorAll("dialog[open]")].at(-1).querySelector(wanted);
        input.value = typed;
        input.dispatchEvent(new Event("input", { bubbles: true }));
      },
      selector,
      value,
    );
    await quiet(held);
  };
  const pickPerson = async (query) => {
    await type(".chat-list-to-input", query);
    await ev(() => [...document.querySelectorAll("dialog[open]")].at(-1).querySelector(".chat-list-results .chat-list-person").click());
    await quiet();
  };
  const openNewChat = async (query) => {
    await ev(() => document.querySelector('.chat-list-header-button[aria-label="New chat"]').click());
    await pickPerson(query);
  };
  const dialogs = () => ev(() => document.querySelectorAll("dialog[open]").length);
  const closeAll = async () => {
    await ev(() => document.querySelectorAll("dialog[open]").forEach((node) => node.close()));
    await quiet();
  };
  const sent = (line) => mock.take().filter((call) => call.line === line);
  const hash = () => ev(() => location.hash);
  const glyph = (id) => ev((selector) => document.querySelector(`${selector} .chat-list-glyph`)?.dataset.presence, rowOf(id));
  const dotShown = (id) => ev((selector) => (document.querySelector(`${selector} .chat-list-dot`)?.getClientRects().length ?? 0) > 0, rowOf(id));

  await start();
  let calls = mock.take();
  check("presence is read again once live updates started", count(calls, "GET /api/presence") === 2);
  check("older chats load when the end of the list is in view", count(calls, "GET /api/chats/older") === 1, calls.map((call) => call.line));
  check("and their line goes once there are no more", await ev(() => document.querySelector(".chat-list-older") === null));
  check("a one-on-one row has a presence dot", (await glyph("c1")) === "busy" && (await dotShown("c1")));
  check("other rows show none", !(await dotShown("c2")) && !(await dotShown("g1")));
  check("the own avatar has one", await ev(() => document.querySelector(".title-bar .own-avatar .chat-list-glyph")?.dataset.presence === "available"));
  check("an urgent unread chat has the glyph", await ev((selector) => document.querySelector(`${selector} .chat-list-importance`) !== null, rowOf("c1")));
  check(
    "a row counts its unread messages, or has a dot without a count",
    await ev((one, other) => document.querySelector(`${one} .count-badge`)?.textContent === "99+" && document.querySelector(`${other} .unread-dot`) !== null, rowOf("c1"), rowOf("c2")),
  );
  check("the rail counts unread chats that are not muted", (await ev(() => document.querySelector(".rail .rail-badge")?.textContent)) === "4");

  // "More options" is beside the link of its row, not in it: it opens the menu, not the chat.
  await ev((selector) => document.querySelector(selector).focus(), rowOf("c1"));
  for (const type of ["keyDown", "keyUp"]) {
    await page.send("Input.dispatchKeyEvent", { type, key: "Tab", code: "Tab", windowsVirtualKeyCode: 9 });
  }
  check("Tab from a chat link focuses its visible menu button", await ev((selector) => {
    const button = document.querySelector(selector).parentElement.querySelector(".chat-list-more");
    return document.activeElement === button && button.getClientRects().length > 0 && getComputedStyle(button).opacity === "1";
  }, rowOf("c1")));
  const nested = await ev(() => document.querySelectorAll(".chat-list a button").length);
  const was = await hash();
  mock.take();
  await ev((selector) => document.querySelector(selector).parentElement.querySelector(".chat-list-more").click(), rowOf("c1"));
  await quiet();
  const offered = await labels();
  calls = mock.take();
  check(
    "More options opens the menu of the chat and neither opens nor reads it",
    nested === 0 && offered.includes("Hide") && (await hash()) === was && !calls.some((call) => call.line.endsWith("/read")),
    [nested, offered, calls.map((call) => call.line)],
  );
  await closeAll();

  await ev(() => void (window.dotRow = document.querySelector('a.chat-row[href="#/chat/c1"]')));
  mock.take();
  mock.tell({ type: "presence", data: { u1: "available" } });
  const updated = await page.until(() => document.querySelector('a.chat-row[href="#/chat/c1"] .chat-list-glyph').dataset.presence === "available");
  check("a live presence event changes the dot in place", updated && (await ev(() => dotRow.isConnected)));
  await quiet();
  check("and asks for nothing", sent("GET /api/presence").length === 0);

  const pill = (label) => ev((wanted) => [...document.querySelectorAll(".filter-pill")].find((node) => node.textContent === wanted).click(), label);
  await pill("Meeting chats");
  const meetings = await ev(() => [...document.querySelectorAll(".chat-row .chat-name")].map((node) => node.textContent).join());
  await pill("Meeting chats");
  check("Meeting chats shows only meeting chats", meetings === "Weekly sync", meetings);

  // The few rows of a filter leave the end of the list in view: that must not load chat after chat.
  await pill("Unread");
  more = true;
  mock.take();
  mock.tell({ type: "changed", chat: null });
  await quiet();
  check("a filter loads no older chats", sent("GET /api/chats/older").length === 0);
  await pill("Unread");
  await quiet();
  check("without it they load again", sent("GET /api/chats/older").length === 1);

  // A tap on a row that the list drew again meanwhile.
  await ev((selector) => void (window.tapped = document.querySelector(selector)), rowOf("c2"));
  mock.chats.c1.row.preview_sender = "Ann Other";
  mock.tell({ type: "changed", chat: null });
  await quiet();
  // Kept, not drawn again (opening the chat then draws it selected).
  const stayed = await ev(() => tapped.isConnected);
  await ev(() => tapped.click());
  await quiet();
  const tap = [await hash(), stayed];
  check("a tap on a row still opens the chat after a list redraw", tap.join() === "#/chat/c2,true", tap);
  // A second click on the selected row leaves it focused, without redrawing it.
  const at = await ev((selector) => {
    const rect = document.querySelector(selector).getBoundingClientRect();
    return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
  }, rowOf("c2"));
  for (const type of ["mousePressed", "mouseReleased"]) {
    await page.send("Input.dispatchMouseEvent", { type, ...at, button: "left", clickCount: 1 });
  }
  await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 1, y: 1 });
  check("the time returns when the mouse leaves a clicked row", await page.until((selector) => {
    const row = document.querySelector(selector);
    return row === document.activeElement && getComputedStyle(row.querySelector(".chat-time")).visibility === "visible";
  }, rowOf("c2")));
  await ev(() => void (location.hash = "#/"));
  await quiet();

  mock.take();
  await menuOf("c2");
  const items = await labels();
  check("a one-on-one has no group items", !items.includes("Leave chat...") && !items.includes("Rename group chat"), items);
  await pick("Mute");
  check("Mute sends muted: true", sent("PATCH /api/chats/c2")[0]?.body?.muted === true);

  await menuOf("c2");
  await pick("Hide");
  const hidden = sent("PATCH /api/chats/c2");
  const toast = await ev(() => document.querySelector(".toast span")?.textContent);
  check("Hide sends hidden: true and says so", hidden[0]?.body?.hidden === true && toast === '"Ben Sample" hidden', [hidden, toast]);
  await ev(() => document.querySelector(".toast .notice-action").click());
  await quiet();
  check("Undo sends hidden: false", sent("PATCH /api/chats/c2")[0]?.body?.hidden === false);
  await ev(() => void (location.hash = "#/chat/c2"));
  await quiet();
  await menuOf("c1");
  await pick("Hide");
  const other = await hash();
  await menuOf("c2");
  await pick("Hide");
  check("hiding the open chat closes it, another one does not", other === "#/chat/c2" && (await hash()) === "#/", other);

  await menuOf("c2");
  check("Move to section offers the sections and New section", (await labels()).includes("Move to section"));
  await pick("Move to section");
  const targets = await labels();
  await pick("Projects");
  check("a chat moves to a section", targets.join() === "Favorites,Projects,New section" && sent("PUT /api/folders/f1/chats/c2").length === 1, targets);

  await menuOf("g1");
  check("a chat in a section can leave it", (await labels()).includes("Remove from section"));
  await pick("Remove from section");
  check("which deletes it from the folder", sent("DELETE /api/folders/f1/chats/g1").length === 1);

  await menuOf("g1");
  await pick("Leave chat...");
  const asked = [await top(".dialog-title"), await top(".dialog-text")];
  check("Leave asks first", asked[0] === 'Leave "Garden Group"?' && asked[1].startsWith("The 3 other members see that you left."), asked);
  await press("Cancel");
  check("and Cancel leaves nothing", sent("DELETE /api/chats/g1").length === 0);
  await menuOf("g1");
  await pick("Leave chat...");
  await press("Leave");
  check("Leave sends DELETE after the confirm", sent("DELETE /api/chats/g1").length === 1);

  await menuOf("g1");
  await pick("Rename group chat");
  await type(".chat-list-input", "  Garden Club ");
  await press("Save");
  check("rename sends the trimmed name", sent("PATCH /api/chats/g1")[0]?.body?.name === "Garden Club");

  await ev(() => {
    const header = [...document.querySelectorAll(".section-header")].find((node) => node.textContent === "Projects");
    header.dispatchEvent(new PointerEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 100, clientY: 100 }));
  });
  check("a section of the user's has its menu", (await labels()).join() === "Rename section,Delete section");
  await pick("Delete section");
  check("Delete section asks first", (await top(".dialog-title")) === 'Delete section "Projects"?' && sent("DELETE /api/folders/f1").length === 0);
  await press("Delete");
  check("then deletes", sent("DELETE /api/folders/f1").length === 1);

  // Members: list, remove after a confirm, add with no history unless picked.
  await menuOf("g1");
  await pick("View and add participants");
  const members = await ev(() => [...document.querySelectorAll("dialog[open] .chat-list-members .chat-list-person-name")].map((node) => node.textContent).join());
  check("the members dialog lists the members", members === "Dana Demo,Gus Green,Hal Hill" && (await top(".chat-list-you")) === "You", members);
  await ev(() => document.querySelector('dialog[open] .chat-list-icon-button[aria-label="Remove from chat"]').click());
  await quiet();
  const removeAsk = [await top(".dialog-title"), await top(".dialog-text")];
  check("remove asks first", removeAsk.join("|") === "Remove Gus Green from the conversation?|They'll still have access to the chat history." && sent("DELETE /api/chats/g1/members/u2").length === 0, removeAsk);
  await press("Remove");
  check("then removes", sent("DELETE /api/chats/g1/members/u2").length === 1);
  await press("Add people");
  await type(".chat-list-to-input", "pat");
  await page.until(() => [...document.querySelectorAll("dialog[open]")].at(-1).querySelector(".chat-list-results .chat-list-person") !== null);
  await ev(() => [...document.querySelectorAll("dialog[open]")].at(-1).querySelector(".chat-list-results .chat-list-person").click());
  await quiet();
  check("picking someone adds nobody yet", sent("POST /api/chats/g1/members").length === 0);
  // Tab and the next-field arrow of a phone focus it too.
  await ev(() => document.querySelector("dialog[open] .chat-list-days").focus());
  await press("Add");
  const added = sent("POST /api/chats/g1/members")[0]?.body;
  check(
    "Add sends the people with no history and an id",
    JSON.stringify(added?.people) === '[{"id":"p1","name":"Pat Person"}]' && added?.history === "none" && typeof added?.id === "string",
    added,
  );
  await closeAll();

  // New chat: nothing is created before the button that names it.
  await ev(() => document.querySelector('.chat-list-header-button[aria-label="New chat"]').click());
  await type(".chat-list-to-input", "pat");
  await page.until(() => document.querySelector("dialog[open] .chat-list-results .chat-list-person") !== null);
  await ev(() => document.querySelector("dialog[open] .chat-list-results .chat-list-person").click());
  const one = await top(".dialog-button.primary");
  await type(".chat-list-to-input", "quinn");
  await page.until(() => document.querySelector("dialog[open] .chat-list-results .chat-list-person") !== null);
  await ev(() => document.querySelector("dialog[open] .chat-list-results .chat-list-person").click());
  await quiet();
  const two = await top(".dialog-button.primary");
  check("the button names what it does", one === "Start chat" && two === "Create group chat", [one, two]);
  check("nothing is posted while picking", sent("POST /api/chats").length === 0);
  await type('input[placeholder="Group name (optional)"]', " Plans ");
  await press("Create group chat");
  const created = sent("POST /api/chats")[0]?.body;
  check(
    "the button posts the people, name and an id, and opens the chat",
    created?.people?.join() === "p1,p2" && created?.topic === "Plans" && typeof created?.id === "string" && (await hash()) === "#/chat/c2",
    created,
  );
  await menuOf("g1");
  await pick("View and add participants");
  await press("Add people");
  await pickPerson("pat");
  await ev(() => {
    const days = document.querySelector("dialog[open] .chat-list-days");
    days.value = "7";
    days.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await press("Add");
  check("a typed number of days shares them", sent("POST /api/chats/g1/members")[0]?.body?.history === 7);
  await closeAll();

  // While the request runs, another pick does not give the button back.
  const slow = hold();
  const back = mock.route("POST", "/api/chats", () => slow.held);
  const slowDirectory = mock.route("GET", "/api/people", () => ({ body: { people: [], partial: true } }));
  await ev(() => document.querySelector('.chat-list-header-button[aria-label="New chat"]').click());
  await type(".chat-list-to-input", "pat");
  check("a slow directory is not \"No people found\"", (await top(".chat-list-note")) === "The directory is slow. Type again to search it.");
  slowDirectory();
  await closeAll();
  await openNewChat("pat");
  await ev(() => [...document.querySelectorAll("dialog[open] button")].find((node) => node.textContent === "Start chat").click());
  await quiet(1);
  await type(".chat-list-to-input", "quinn", 1);
  await ev(() => document.querySelector("dialog[open] .chat-list-results .chat-list-person").click());
  const pressable = () => ev(() => !document.querySelector("dialog[open] .dialog-button.primary").disabled);
  check("a pick while the chat is created does not offer the button again", !(await pressable()));
  slow.release({ status: 502, body: { error: "not sent" } });
  await quiet();
  check("a failure does", await pressable());
  back();
  await closeAll();

  // Picking the same group in reverse order must join the pending request, not create a second group.
  const group = hold();
  const unholdGroup = mock.route("POST", "/api/chats", () => group.held);
  mock.take();
  for (const [first, second] of [["pat", "quinn"], ["quinn", "pat"]]) {
    await openNewChat(first);
    await pickPerson(second);
    await ev(() => document.querySelector("dialog[open] .dialog-button.primary").click());
    holding = 2;
    await quiet();
    if (first === "pat") await closeAll();
  }
  group.release({ status: 504, body: { error: "maybe sent" } });
  holding = 0;
  await quiet();
  const groupPosts = sent("POST /api/chats");
  check("the same group in reverse order is created once, in the original order", groupPosts.length === 1 && groupPosts[0].body.people.join() === "p1,p2");
  check("only the open dialog shows the warning", await ev(() =>
    document.querySelector("dialog[open]").textContent.includes("may have been created") && !document.querySelector(".toast:popover-open")?.textContent.includes("may have been created"),
  ));
  unholdGroup();
  await closeAll();

  // Closed before the answer: the warning still shows, above the participants too.
  const warned = async (path, open, button, words) => {
    const answer = hold();
    const undo = mock.route("POST", path, () => answer.held);
    await open();
    mock.take();
    const click = () => ev((label) => [...document.querySelectorAll("dialog[open] button")].findLast((node) => node.textContent === label).click(), button);
    await click();
    await quiet(1);
    if (button === "Create") {
      await type(".chat-list-input", "Work again", 1);
      await click();
    }
    await ev(() => [...document.querySelectorAll("dialog[open]")].at(-1).close());
    // Opened again for the same while it runs: it waits on the one under way.
    holding = 1;
    await closeAll();
    await open();
    await click();
    await quiet();
    const waits = await ev(() => [...document.querySelectorAll("dialog[open]")].at(-1).querySelector(".dialog-button.primary").disabled);
    await ev(() => [...document.querySelectorAll("dialog[open]")].at(-1).close());
    holding = 0;
    answer.release({ status: 504, body: { error: "maybe sent" } });
    await quiet();
    const toast = await ev(() => document.querySelector(".toast:popover-open")?.textContent);
    const posts = mock.take().filter((call) => call.line.startsWith("POST ")).length;
    check(
      `closed while it runs, "${button}" still warns for a closed dialog, and ran once when started again`,
      toast?.startsWith(words) && !toast.includes("close this") && posts === 1 && waits === true,
      [toast, posts, waits],
    );
    // Settled: the next try is a request of its own.
    await open();
    mock.take();
    await click();
    await quiet();
    const after = mock.take().filter((call) => call.line.startsWith("POST ")).length;
    check(`after the answer, "${button}" sends again`, after === 1, after);
    undo();
    await closeAll();
  };
  await warned("/api/chats", () => openNewChat("pat"), "Start chat", "The chat may have been created.");
  await warned(
    "/api/chats/g1/members",
    async () => {
      await menuOf("g1");
      await pick("View and add participants");
      await press("Add people");
      await pickPerson("pat");
    },
    "Add",
    "They may have been added.",
  );
  await warned(
    "/api/folders",
    async () => {
      await menuOf("c2");
      await pick("Move to section");
      await pick("New section");
      await type(".chat-list-input", "Work");
    },
    "Create",
    "The section may have been created.",
  );

  // Pressed again after each answer: only an answer the server keeps for the id makes it a new one.
  for (const [what, answer, same, unsure = same] of [
    ["maybe sent", { status: 504, body: { error: "maybe sent" } }, true],
    ["a proxy's JSON error", { status: 502, body: { error: "bad gateway" } }, true],
    ["a proxy's 403", { status: 403, body: { error: "forbidden" } }, true],
    ["a broken connection", { drop: true }, true],
    ["not sent", { status: 502, body: { error: "not sent" } }, false],
    ["a refused name", { status: 400, body: { error: "topic" } }, true, false],
  ]) {
    const takeBack = mock.route("POST", "/api/chats", () => answer);
    await openNewChat("pat");
    mock.take();
    await press("Start chat");
    const said = (await ev(() => document.querySelector("dialog[open]").textContent)).includes("may have been created");
    await press("Start chat");
    const ids = new Set(sent("POST /api/chats").map((call) => call.body.id));
    check(`after ${what} the next press is ${same ? "the same request" : "a new one"}`, said === unsure && ids.size === (same ? 1 : 2), [said, ids.size]);
    takeBack();
    await closeAll();
  }
  await ev(() => void (location.hash = "#/chat/g1"));
  await quiet();
  check("a group's header offers its participants", await ev(() => document.querySelector('.header-action[aria-label="View and add participants"]') !== null));
  await ev(() => void (location.hash = "#/"));
  await quiet();

  // Search: Ctrl+K, a query, the arrows and Enter.
  mock.take();
  await ev(() => window.dispatchEvent(new KeyboardEvent("keydown", { key: "k", ctrlKey: true, bubbles: true })));
  check("Ctrl+K opens search", (await ev(() => document.querySelector("dialog[open] .chat-list-search-input")?.placeholder)) === "Jump to a chat, channel, person or message");
  await type(".chat-list-search-input", "plan");
  await page.until(() => document.querySelector("dialog[open] .chat-list-hit") !== null);
  const groups = await ev(() => [...document.querySelectorAll("dialog[open] .chat-list-group")].map((node) => node.textContent).join());
  check("search shows chats, people and messages", groups === "Chats,People,Messages" && (await top(".chat-list-hit")) === "plan", groups);
  const key = (name) => ev((wanted) => document.querySelector(".chat-list-search-input").dispatchEvent(new KeyboardEvent("keydown", { key: wanted, bubbles: true })), name);
  await key("ArrowDown");
  await key("ArrowDown");
  calls = mock.take();
  check("searching asks /api/search and marks nothing read", count(calls, "GET /api/search?q=plan") === 1 && !calls.some((call) => call.line.endsWith("/read")), calls.map((call) => call.line));
  // The next text: until its own answer comes, Enter has nothing to open.
  const late = hold();
  const takeBack = mock.route("GET", "/api/search", () => late.held);
  await type(".chat-list-search-input", "plans", 1);
  await key("Enter");
  const waiting = [await hash(), await dialogs(), await ev(() => document.querySelectorAll("dialog[open] .chat-list-search-list button").length)];
  check("Enter opens nothing of the text before", waiting.join() === "#/,1,0", waiting);
  late.release({ status: 500, body: { error: "store" } });
  await quiet();
  await key("Enter");
  check("a failed search says so and opens nothing", (await top(".chat-list-note")) === "Search failed" && (await hash()) === "#/");
  takeBack();
  await type(".chat-list-search-input", "plan");
  await key("ArrowDown");
  await key("ArrowDown");
  await key("Enter");
  await quiet();
  check("Enter on a message opens it", (await hash()) === "#/chat/c2/m5" && (await dialogs()) === 0);
  await ev(() => void (location.hash = "#/"));
  await quiet();

  // Quick views list and only navigate.
  await ev(() => localStorage.setItem("rt.drafts", JSON.stringify({ drafts: [["c1", "half a thought"], ["gone", "of a chat not listed"]] })));
  mock.take();
  const quick = async (label) => {
    await ev((wanted) => document.querySelector(`.chat-list-quick-row[aria-label="${wanted}"]`).click(), label);
    await quiet();
    const shown = await ev(() => [...document.querySelectorAll("dialog[open] .chat-list-quick-item, dialog[open] .chat-list-empty")].map((node) => node.textContent));
    if (label !== "Saved") await closeAll();
    return shown;
  };
  const mentions = await quick("Mentions");
  const draftsShown = await quick("Drafts");
  const saved = await quick("Saved");
  calls = mock.take();
  check("Mentions says when there are none", mentions[0]?.startsWith("No mentions yet."), mentions);
  check("Drafts lists the drafts of listed chats", draftsShown.length === 1 && draftsShown[0].includes("half a thought"), draftsShown);
  check("Saved lists the saved messages", saved.length === 1 && saved[0].includes("keep this"), saved);
  check("and says how many it left out", (await top(".chat-list-left-out")) === "3 more in channels or older chats");
  check("quick views mark nothing read", !calls.some((call) => call.line.endsWith("/read")), calls.map((call) => call.line));
  await ev(() => document.querySelector("dialog[open] .chat-list-quick-item").click());
  await quiet();
  check("a tap opens the message", (await hash()) === "#/chat/c1/m3" && (await dialogs()) === 0);
  await ev(() => void (location.hash = "#/"));
  await quiet();

  // Own status.
  const account = async () => {
    await ev(() => document.querySelector(".title-bar .own-avatar").click());
    await quiet();
  };
  await account();
  check("the account menu shows the availability", (await top(".menu-item .menu-label")) === "Available");
  await pick("Available");
  await pick("Busy");
  check("a new status is sent", sent("PUT /api/status/own")[0]?.body?.availability === "Busy");
  await account();
  await pick("Set status message");
  const done = () => ev(() => [...document.querySelectorAll("dialog[open] .dialog-button")].map((node) => node.disabled).join());
  check("nothing to clear and nothing to save yet", (await done()) === "true,true");
  await type(".chat-list-note-input", "Out to lunch");
  await press("Done");
  check("a status message is sent", sent("PUT /api/status/own")[0]?.body?.note?.text === "Out to lunch");

  // One set on another device since the page loaded, with an end.
  const until = "2030-01-02T17:00:00.000Z";
  const ownIs = (answer) => mock.route("GET", "/api/status/own", () => answer);
  ownIs({ body: { ...OWN, note: { text: "On a train", show_when_messaged: true, expires_at: until } } });
  await account();
  await pick("Set status message");
  const kept = await ev(() => [document.querySelector(".chat-list-note-input").value, document.querySelector("dialog[open] select").selectedOptions[0].textContent].join());
  await type(".chat-list-note-input", " ");
  const empty = await done();
  await type(".chat-list-note-input", "On a late train");
  await press("Done");
  const note = sent("PUT /api/status/own")[0]?.body?.note;
  check("an edited message keeps its end", kept === "On a train,Keep current" && JSON.stringify(note) === JSON.stringify({ text: "On a late train", show_when_messaged: true, expires_at: until }), [kept, note]);
  check("emptying the text is not clearing it", empty === "false,true", empty);
  await account();
  await pick("Set status message");
  const unread = ownIs({ status: 502, body: { error: "teams" } });
  await press("Done");
  check("a saved message closes the editor, although it could not be read back", (await dialogs()) === 0);
  unread();
  await account();
  await pick("Set status message");
  mock.take();
  await press("Clear message");
  check("Clear message clears it", sent("PUT /api/status/own")[0]?.body?.note === null);
  ownIs({ status: 502, body: { error: "teams" } });
  await account();
  await pick("Set status message");
  check(
    "no editor opens when the message could not be read",
    (await dialogs()) === 0 && (await ev(() => document.querySelector(".toast")?.textContent)) === "Your status message could not be read. Try again.",
  );

  // A new 1:1 that Teams keeps under another id: the open chat moves there, another stays.
  const shown = await hash();
  await ev(() => void (location.hash = "#/chat/c2"));
  await quiet();
  mock.tell({ type: "rekeyed", data: { from: "c9", to: "c1" } });
  await quiet();
  const stays = await hash();
  mock.tell({ type: "rekeyed", data: { from: "c2", to: "c1" } });
  const moved = await page.until(() => location.hash === "#/chat/c1");
  await quiet();
  check("a chat Teams moved to another id opens there, and only that one", stays === "#/chat/c2" && moved, stays);
  await ev((back) => void (location.hash = back), shown);
  await quiet();

  mock.take();
  await page.size(390, 844, true);
  await quiet();
  check("a phone has Search in the list header", await ev(() => document.querySelector(".page-header .chat-list-phone")?.getClientRects().length > 0));
  await page.size(1440, 900);
}
