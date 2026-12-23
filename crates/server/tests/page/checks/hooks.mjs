// The slots features add themselves to (web/README.md): a feature made for this check, in place of
// the calendar's file, uses most of them.
import { chat, text } from "../mock.mjs";

const FEATURE = String.raw`
import { api } from "../../api.js";
import { el } from "../../dom.js";
import * as registry from "../../registry.js";
import { confirm, menu, pickChats, toast } from "../../ui.js";
const { app } = registry;
window.t = { app, api, confirm, menu, pickChats, toast, log: [], notes: new Map() };
const note = (...what) => void t.log.push(what.join(" "));
registry.views.push({
  id: "test",
  create: () => ({
    list: el("aside", "island sidebar test-list", "list"),
    main: el("main", "island test-main", "main"),
    open: (parts) => note("open", ...parts),
    close: () => note("close"),
  }),
});
registry.rail.push({ id: "test", order: 90, label: "Test", icon: "bolt", badge: () => 3 });
registry.settings.push({ id: "test", title: "Test section", create: () => el("p", "test-setting", "setting") });
registry.headerTabs.push({ id: "test", label: "Shared", create: (chat) => ({ element: el("div", "test-tab", chat.title), close: () => note("tab closed") }) });
registry.headerActions.push({ id: "test", label: "Call", icon: "call", run: (chat) => note("call", chat.id) });
registry.strips.push({ id: "test", place: "top", create: () => { const element = el("div", "test-strip"); return { element, setChat: (chat) => (element.textContent = chat ? chat.title : "") }; } });
registry.messageActions.push({ id: "test", order: 1, quick: true, label: (message) => "Note " + message.id, icon: "edit", run: (message, ctx) => { t.notes.set(message.id, "noted"); ctx.redraw(message.id); } });
registry.messageParts.push({ id: "test", place: "bottom", draw: (message) => t.notes.has(message.id) && el("div", "test-part", t.notes.get(message.id)) });
registry.reactionRenderers.push({ id: "test", matches: (reaction) => reaction.emoji === "own", draw: () => "OWN", toggle: (message) => note("toggle", message.id) });
registry.spanRenderers.unshift({ id: "emoji", draw: (span) => el("b", "test-emoji", span.name) });
registry.chatMenu.push({ id: "test", label: "Mute", icon: "notifications_off", run: (chat) => note("mute", chat.id) });
registry.composerButtons.push({ id: "test", label: "Smile", icon: "mood", run: (composer) => composer.insert(":-)") });
registry.composerHooks.push({ id: "test", keydown: (composer, event) => event.key === "Enter" && t.hold, payload: () => ({ extra: 1 }), done: (composer, { outcome }) => note(outcome) });
registry.live.push({ id: "throws", type: "typing", handle: () => { throw new Error("a broken feature"); } });
registry.messageParts.push({ id: "throws", place: "top", draw: () => { throw new Error("a broken feature"); } });
registry.live.push({ id: "test", type: "typing", handle: ({ data }) => note("typing", data.chat) });
registry.shortcuts.push({ id: "test", keys: "mod+j", label: "Jump", run: () => note("jump") });
registry.shortcuts.push({ id: "test2", keys: "j", label: "Down", run: () => note("down") });
`;

export default async function (checks) {
  const { mock, page, check, quiet, start, openChat, closeChat, bubbles, count } = checks;
  mock.route("GET", "/features/calendar/calendar.js", () => ({ headers: { "content-type": "text/javascript" }, body: FEATURE }));
  mock.chats.c3 = chat("c3", "Cat Third", (i) => text(`third ${i}`));
  const { messages } = mock.chats.c1;
  Object.assign(messages.at(-1), {
    spans: [{ t: "emoji", name: "cat" }],
    reactions: [{ emoji: "own", label: null, count: 1, mine: false, supported: false }],
  });
  const log = () => page.ev(() => t.log.splice(0).join());
  const click = (selector) => page.ev((to) => document.querySelector(to).click(), selector);
  const seen = (selector) =>
    page.ev((to) => [...document.querySelectorAll(to)].some((node) => node.getClientRects().length > 0), selector);
  const go = async (hash) => {
    await page.ev((to) => void (location.hash = to), hash);
    await quiet();
  };

  await start();
  check("a second view shows the rail item and its badge", (await seen(".rail .rail-badge")) && !(await seen(".tab-bar")));
  await go("#/test/a/b%2Fc");
  const panes = [await seen(".test-list"), await seen(".test-main"), await seen(".conversation"), await seen(".chat-list")];
  check("a view takes both panes and gets its parts", panes.join() === "true,true,false,false" && (await log()) === "open a b/c", panes);
  await go("#/settings");
  check("settings show the sections, the view is closed", (await seen(".test-setting")) && (await log()) === "close");
  await page.size(390, 844, true);
  await go("#/");
  check("a phone has a tab bar beside the list", (await seen(".tab-bar")) && !(await seen(".rail")));
  await openChat("c1");
  check("and none in an open chat", !(await seen(".tab-bar")) && (await seen(".tabs")));
  await page.size(1440, 900);

  check("a part that throws breaks no message", (await page.ev(() => document.querySelectorAll(".bubble .body").length)) === 50);
  check("a strip knows the chat", (await page.ev(() => document.querySelector(".test-strip").textContent)) === "Ann Other");
  await click(".header-action");
  check("a header action gets the chat", (await log()) === "call c1");
  mock.take();
  await page.ev(() => document.querySelectorAll(".tab")[1].click());
  mock.arrive("c1");
  await quiet();
  const unread = count(mock.take(), "POST /api/chats/c1/read") === 0;
  check("a tab covers the messages, which are not marked read", (await seen(".test-tab")) && unread);
  await click(".tab");
  await quiet();
  const read = count(mock.take(), "POST /api/chats/c1/read") === 1;
  check("back in the chat they are", !(await seen(".test-tab")) && read && (await log()) === "tab closed");

  // The menu of a message outlives its row, and what it did shows in the new one.
  await page.ev(() => {
    window.row = [...document.querySelectorAll(".msg-row")].at(-1);
    row.querySelector(".message-tools button:last-child").click();
  });
  Object.assign(messages.at(-1), { edited: true });
  mock.tell({ type: "changed", chat: "c1" });
  await quiet();
  check("a menu stays open when its row is drawn again", (await seen(".menu")) && !(await page.ev(() => row.isConnected)));
  await click(".menu-item");
  check("the action draws its part", (await page.ev(() => [...document.querySelectorAll(".msg-row")].at(-1).querySelector(".test-part")?.textContent)) === "noted");
  const custom = await page.ev(() => {
    const pill = [...document.querySelectorAll(".reaction")].find((node) => node.textContent === "OWN1");
    pill.click();
    return [pill.disabled, document.querySelector(".test-emoji").textContent];
  });
  check("custom reactions and spans", custom.join() === "false,cat" && (await log()) === "toggle m119", custom);

  const enter = () =>
    page.ev(() => document.querySelector(".composer-input").dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
  const box = () => page.ev(() => document.querySelector(".composer-input").value);
  const sent = () => mock.take().filter(({ line }) => line === "POST /api/chats/c1/messages");
  await click(".composer-button");
  await page.ev(() => void (t.hold = true));
  await enter();
  check("a hook keeps Enter to itself", (await box()) === ":-)" && sent().length === 0);
  await page.ev(() => {
    t.hold = false;
    t.app.composer.setMode({ title: "Edit", initialText: "old", submit: (payload) => t.api("PATCH", "/api/edit", payload) });
  });
  mock.route("PATCH", "/api/edit", () => ({ status: 502, body: { error: "not sent" } }));
  await enter();
  await quiet();
  check("a failed edit comes back", (await box()) === "old" && (await seen(".composer-mode")) && (await log()) === "not sent");
  mock.route("PATCH", "/api/edit", () => ({ status: 204 }));
  await enter();
  await quiet();
  check("a saved edit leaves the draft as it was", (await box()) === ":-)" && !(await seen(".composer-mode")) && (await log()) === "sent");
  mock.take();
  await enter();
  await quiet();
  check("a hook adds to what is sent", sent()[0]?.body.extra === 1);
  await log();

  await page.ev(() => {
    const key = (init) => document.querySelector(".composer-input").dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, ...init }));
    key({ key: "j" });
    key({ key: "j", ctrlKey: true });
  });
  mock.tell({ type: "typing", data: { chat: "c1" } });
  await quiet();
  check("shortcuts leave typed keys alone, live events arrive", (await log()) === "jump,typing c1");

  await page.ev(() => t.app.conversation.keepUnread());
  mock.take();
  mock.arrive("c1");
  await quiet();
  check("a chat kept unread is not marked read", count(mock.take(), "POST /api/chats/c1/read") === 0);

  await go("#/chat/c3/m3");
  const there = await page.ev(() => {
    const body = [...document.querySelectorAll(".body")].find((node) => node.firstChild.data === "third 3");
    const box = body?.getBoundingClientRect();
    return Boolean(box) && box.top > 0 && box.bottom < innerHeight;
  });
  check("an address with a message pages back to it", there && (await bubbles()) === 120);

  await closeChat();
  await page.ev(() => {
    const row = [...document.querySelectorAll(".chat-row")].at(-1);
    row.dispatchEvent(new PointerEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 100, clientY: 100 }));
  });
  await click(".menu-item");
  check("the menu of a chat", (await log()) === "mute c3");
  await page.ev(() => void (window.chatRow = document.querySelector(".chat-row")));
  mock.tell({ type: "changed", chat: null });
  await quiet();
  check("a refresh keeps the rows of the list", await page.ev(() => chatRow.isConnected));

  const picks = page.ev(() => t.pickChats({ title: "Forward", action: "Forward", max: 1, search: async () => [{ id: "p1", title: "Pat Person", kind: "oneOnOne" }] }));
  await page.until(() => document.querySelector(".picker-row") !== null);
  await page.ev(() => {
    const input = document.querySelector(".picker-input");
    input.value = "pat";
    input.dispatchEvent(new Event("input"));
  });
  await page.until(() => document.querySelector(".picker-row")?.textContent === "PPPat Person");
  await click(".picker-row");
  await click(".dialog-button.primary");
  check("the picker gives the picked rows", (await picks)?.[0]?.id === "p1");
  const asks = () => page.ev(() => t.confirm({ title: "Leave?", text: "You leave.", action: "Leave", danger: true }));
  const no = asks();
  await click(".dialog-button");
  const said = [await no];
  const yes = asks();
  // A second tap of the one that opened it, on a phone, lands on its button.
  const early = await page.ev(
    () =>
      new Promise((resolve) =>
        setTimeout(() => {
          document.querySelector(".dialog-button.danger").click();
          // A button closes its dialog after its `run`, a microtask later.
          setTimeout(() => resolve(document.querySelector("dialog[open]") !== null), 0);
        }, 150),
      ),
  );
  await page.ev(() => new Promise((resolve) => setTimeout(resolve, 350)));
  await click(".dialog-button.danger");
  check("confirm says what was pressed", [...said, await yes].join() === "false,true");
  check("its button does nothing at 150 ms, and works at 500", early);
}
