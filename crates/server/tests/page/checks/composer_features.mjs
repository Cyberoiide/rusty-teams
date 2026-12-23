// The composer feature (web/features/composer): attachments, mentions, GIFs, formatting, scheduled
// send, slash commands, Copilot rewrite and the phone's "+" menu.

const SEND = "POST /api/chats/c1/messages";
const UPLOADS = "/api/chats/c1/uploads";
const GIF = {
  url: "https://media0.giphy.com/media/demo1/giphy.gif",
  preview: "https://media0.giphy.com/media/demo1/200w.gif",
  title: "Demo wave",
  width: 200,
  height: 150,
  preview_width: 200,
  preview_height: 150,
};
const TILE = '<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10"/></svg>';

// Calls every file's page makes once a chat is open.
export function routes(mock) {
  mock.route("GET", /^\/api\/chats\/([^/]+)\/scheduled$/, () => ({ body: [] }));
}

export default async function ({ mock, page, check, quiet, hold, start, openChat }) {
  const type = (typed) =>
    page.ev((value) => {
      const input = document.querySelector(".composer-input");
      input.focus();
      input.value = value;
      input.dispatchEvent(new Event("input", { bubbles: true }));
    }, typed);
  const key = (init) =>
    page.ev((given) => {
      const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...given });
      document.querySelector(".composer-input").dispatchEvent(event);
    }, init);
  const enter = () => key({ key: "Enter" });
  const box = () => page.ev(() => document.querySelector(".composer-input").value);
  const click = (selector) => page.ev((to) => document.querySelector(to).click(), selector);
  const clickText = (selector, text) =>
    page.ev(([to, words]) => [...document.querySelectorAll(to)].find((node) => node.textContent.includes(words)).click(), [selector, text]);
  const seen = (selector) =>
    page.ev((to) => [...document.querySelectorAll(to)].some((node) => node.getClientRects().length > 0), selector);
  const chips = () => page.ev(() => document.querySelectorAll(".composer-chip").length);
  const calls = (line) => mock.take().filter((call) => call.line.startsWith(line));
  const sends = (taken) => taken.filter((call) => call.line === SEND);
  const files = (name, content, mime) =>
    page.ev(([fileName, body, kind]) => {
      window.composerFiles = new DataTransfer();
      composerFiles.items.add(new File([body], fileName, { type: kind }));
    }, [name, content, mime]);
  const paste = async (name, content, mime) => {
    await files(name, content, mime);
    await page.ev(() => {
      const event = new ClipboardEvent("paste", { clipboardData: composerFiles, bubbles: true, cancelable: true });
      document.querySelector(".composer-input").dispatchEvent(event);
    });
  };

  let uploaded = 0;
  let uploadAnswer = () => ({ status: 201, body: { id: `up${++uploaded}` } });
  mock.route("POST", UPLOADS, (call) => uploadAnswer(call));
  mock.route("DELETE", /^\/api\/chats\/c1\/uploads\/([^/]+)$/, () => ({ status: 204 }));

  await start();
  await openChat("c1");
  mock.take();

  // Attachments.
  await paste("notes.txt", "hello file", "text/plain");
  await quiet();
  let taken = mock.take();
  const upload = taken.find((call) => call.line === `POST ${UPLOADS}`);
  check("a pasted file makes a chip and sends nothing", (await chips()) === 1 && sends(taken).length === 0, taken.map((call) => call.line));
  const body = upload?.body || {};
  const base64 = Buffer.from("hello file").toString("base64");
  check(
    "the chip uploads as base64 JSON",
    body.kind === "file" && body.name === "notes.txt" && body.data === base64 && /^[0-9a-f]{32}$/.test(body.id),
    body,
  );
  await enter();
  await quiet();
  const onlyChip = sends(mock.take())[0]?.body || {};
  check(
    "send with only a chip names the upload, with no text",
    onlyChip.text === "" && JSON.stringify(onlyChip.uploads) === '["up1"]' && (await chips()) === 0,
    onlyChip,
  );

  await paste("photo.png", "not really a png", "image/png");
  await quiet();
  const picture = await page.ev(() => document.querySelector(".composer-chip-thumb")?.src || "");
  taken = mock.take();
  check("a picture uploads as a picture with a thumbnail", picture.startsWith("blob:") && taken.at(-1)?.body?.kind === "picture", picture);
  await click(".composer-chip-remove");
  await quiet();
  taken = mock.take();
  check("the remove cross forgets the upload", (await chips()) === 0 && taken.some((call) => call.line === `DELETE ${UPLOADS}/up2`), taken.map((call) => call.line));

  // Word and Excel copy text with a picture of it: the text is pasted, no chip.
  const kept = await page.ev(() => {
    const data = new DataTransfer();
    data.setData("text/plain", "Quarterly figures");
    data.setData("text/html", "<table><tr><td>Quarterly figures</td></tr></table>");
    data.items.add(new File(["png"], "image.png", { type: "image/png" }));
    const event = new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true });
    document.querySelector(".composer-input").dispatchEvent(event);
    return !event.defaultPrevented;
  });
  await quiet();
  taken = mock.take();
  check("text pasted from Word stays text", kept && (await chips()) === 0 && !taken.some((call) => call.line === `POST ${UPLOADS}`), taken.map((call) => call.line));
  for (const [what, type, value] of [["a file copied with its name", "text/plain", "image.png"], ["an image copied from a page", "text/html", '<img src="x">']]) {
    await page.ev(([kind, content]) => {
      const data = new DataTransfer();
      data.setData(kind, content);
      data.items.add(new File(["png"], "image.png", { type: "image/png" }));
      document.querySelector(".composer-input").dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
    }, [type, value]);
    await quiet();
    check(`${what} makes a chip`, (await chips()) === 1);
    await click(".composer-chip-remove");
    await quiet();
  }
  mock.take();

  uploadAnswer = () => ({ status: 502, body: { error: "not sent" } });
  await paste("plan.txt", "plan", "text/plain");
  await quiet();
  await type("with a file");
  await enter();
  await quiet();
  check("a failed upload holds the send back", sends(mock.take()).length === 0 && (await seen(".composer-chip-failed .composer-chip-retry")));
  uploadAnswer = () => ({ status: 201, body: { id: `up${++uploaded}` } });
  await click(".composer-chip-retry");
  await quiet();
  mock.take();
  let undo = mock.route("POST", "/api/chats/c1/messages", () => ({ status: 502, body: { error: "not sent" } }));
  await enter();
  await quiet();
  undo();
  taken = mock.take();
  const problem = await page.ev(() => document.querySelector(".composer-problem").textContent);
  check(
    "a not-sent answer removes the chips and says so",
    (await chips()) === 0 && (await box()) === "with a file" && problem === "Not sent. Try again." && (await seen(".toast")),
    [problem, taken.map((call) => call.line)],
  );
  await page.ev(() => document.querySelectorAll(".toast").forEach((node) => node.remove()));

  // The server forgets an upload after a day: the page must not send its chip again and again.
  await paste("old.txt", "old", "text/plain");
  await quiet();
  undo = mock.route("POST", "/api/chats/c1/messages", () => ({ status: 400, body: { error: "uploads" } }));
  await enter();
  await quiet();
  undo();
  mock.take();
  const told = await page.ev(() => document.querySelector(".toast")?.textContent || "");
  const left = await chips();
  await enter();
  await quiet();
  const after = sends(mock.take())[0]?.body;
  check(
    "chips the server forgot go, with a word about it, and the text can go again",
    left === 0 && told.includes("Add them again") && after?.text === "with a file" && after.uploads === undefined,
    [left, told, after],
  );
  await type("");

  await files("dropped.txt", "dropped", "text/plain");
  await page.ev(() => {
    const event = new DragEvent("drop", { dataTransfer: composerFiles, bubbles: true, cancelable: true });
    document.querySelector(".timeline").dispatchEvent(event);
    window.dropKept = event.defaultPrevented;
  });
  await quiet();
  check("a file dropped on the messages makes a chip", (await chips()) === 1 && (await page.ev(() => dropKept)) && sends(mock.take()).length === 0);
  await click(".composer-chip-remove");
  await quiet();
  mock.take();

  // Mentions.
  let asked = [];
  mock.route("GET", "/api/chats/c1/mentions", ({ url }) => {
    asked.push(url.searchParams.get("q"));
    return { body: [{ kind: "user", id: "u9", name: "Zoe Example", detail: "Designer" }] };
  });
  await type("hi @zo");
  await page.until(() => document.querySelector(".composer-mentions .composer-suggest-row") !== null);
  await enter();
  await quiet();
  check("Enter in the mention list picks and does not send", (await box()) === "hi @Zoe Example " && sends(mock.take()).length === 0 && asked.at(-1) === "zo", [await box(), asked]);
  await enter();
  await quiet();
  const mentioned = sends(mock.take())[0]?.body || {};
  check(
    "a picked mention goes out",
    JSON.stringify(mentioned.mentions) === JSON.stringify([{ kind: "user", id: "u9", text: "Zoe Example" }]),
    mentioned,
  );
  await type("mail me@example.com");
  await enter();
  await quiet();
  check("an @ inside a word is no mention", sends(mock.take())[0]?.body.mentions === undefined);

  // Two people of one name, and mentions out of typing order.
  const people = {
    al: [{ kind: "user", id: "a1", name: "Alex Kim" }, { kind: "user", id: "a2", name: "Alex Kim" }],
    be: [{ kind: "user", id: "u2", name: "Ben Sample" }],
    an: [{ kind: "user", id: "u1", name: "Ann Other" }],
    ann: [{ kind: "user", id: "n1", name: "Ann" }],
    "Ann L": [{ kind: "user", id: "n2", name: "Ann Lee" }],
    sa: [{ kind: "user", id: "s1", name: "Sam" }, { kind: "user", id: "s2", name: "Sam" }],
    bo: [{ kind: "user", id: "b1", name: "Bob" }],
  };
  const undoPeople = mock.route("GET", "/api/chats/c1/mentions", ({ url }) => ({ body: people[url.searchParams.get("q")] || [] }));
  const typeAt = (value, caret) =>
    page.ev(([text, at]) => {
      const input = document.querySelector(".composer-input");
      input.focus();
      input.value = text;
      input.setSelectionRange(at, at);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    }, [value, caret]);
  const pickRow = async (index) => {
    await page.until(() => document.querySelectorAll(".composer-mentions .composer-suggest-row").length > 0);
    await quiet();
    for (let i = 0; i < index; i++) await key({ key: "ArrowDown" });
    await enter();
    await quiet();
  };
  await type("@al");
  await pickRow(0);
  await type("");
  await type("@al");
  await pickRow(1);
  await enter();
  await quiet();
  const again = sends(mock.take())[0]?.body.mentions;
  check("a deleted mention is forgotten: the new pick of that name goes out", JSON.stringify(again) === JSON.stringify([{ kind: "user", id: "a2", text: "Alex Kim" }]), again);
  await type("@be");
  await pickRow(0);
  await typeAt(`@an ${await box()}`, 3);
  await pickRow(0);
  await enter();
  await quiet();
  const ordered = sends(mock.take())[0]?.body.mentions?.map((mention) => mention.id);
  check("mentions go out in the order of the text", JSON.stringify(ordered) === JSON.stringify(["u1", "u2"]), ordered);
  const sendIds = async () => {
    await enter();
    await quiet();
    return sends(mock.take())[0]?.body.mentions?.map((mention) => mention.id);
  };
  // "@Ann Lee hi @Ann", Ann picked first: each keeps its own place.
  await type("hi @ann");
  await pickRow(0);
  await typeAt(`@Ann L ${await box()}`, 6);
  await pickRow(0);
  const prefixed = await sendIds();
  check("a name that starts another names its own place", JSON.stringify(prefixed) === JSON.stringify(["n2", "n1"]), prefixed);
  // Two people named Sam, the first deleted with Backspace: the second stays.
  await type("@sa");
  await pickRow(0);
  await typeAt(`${await box()}@sa`, (await box()).length + 3);
  await pickRow(1);
  await page.ev(() => {
    const input = document.querySelector(".composer-input");
    input.setRangeText("", 0, 5, "start");
    input.setSelectionRange(0, 0);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const sam = await sendIds();
  check("of two picks of one name, the one deleted is the one dropped", JSON.stringify(sam) === JSON.stringify(["s2"]), sam);
  // `@Bob` in code before the picks: they still go out in the order of the text.
  await type("`@Bob` @an");
  await pickRow(0);
  await typeAt(`${await box()}@bo`, (await box()).length + 3);
  await pickRow(0);
  const coded = await sendIds();
  check("a name in code before the picks moves no pick", JSON.stringify(coded) === JSON.stringify(["u1", "b1"]), coded);
  // A pick of the draft waits while another message is edited.
  await type("@an");
  await pickRow(0);
  await page.ev(async () => (await import("/registry.js")).app.composer.setMode({ title: "Editing", initialText: "old words", submit: async () => {} }));
  await type("new words");
  await enter();
  await quiet();
  mock.take();
  const waited = await sendIds();
  check("a pick of the draft outlives the edit of another message", JSON.stringify(waited) === JSON.stringify(["u1"]), waited);
  // A send that is not sent comes back with its picks, also when something was typed meanwhile.
  await type("@an");
  await pickRow(0);
  const slow = hold();
  const undoSlow = mock.route("POST", "/api/chats/c1/messages", () => slow.held);
  await enter();
  await type("x");
  slow.release({ status: 502, body: { error: "not sent" } });
  await quiet();
  undoSlow();
  mock.take();
  const back = await box();
  const retried = await sendIds();
  check("a send that failed is retried with its mentions", back === "@Ann Other \nx" && JSON.stringify(retried) === JSON.stringify(["u1"]), [back, retried]);
  // Bold around a mention keeps it.
  await type("@an");
  await pickRow(0);
  await page.ev(() => document.querySelector(".composer-input").setSelectionRange(0, 10));
  await key({ key: "b", code: "KeyB", ctrlKey: true });
  const boldBox = await box();
  const bold = await sendIds();
  check("a mention made bold still goes out", boldBox.startsWith("**@Ann Other**") && JSON.stringify(bold) === JSON.stringify(["u1"]), [boldBox, bold]);
  // A mention put in code names nobody, and leaves the next one of its name alone.
  await type("@sa");
  await pickRow(0);
  await typeAt("`@Sam` ", 6);
  await typeAt("`@Sam` @sa", 10);
  await pickRow(1);
  const inCode = await sendIds();
  check("a pick in code does not take the place of the next of its name", JSON.stringify(inCode) === JSON.stringify(["s2"]), inCode);
  // An unclear send, with its text put back by hand.
  await type("@an");
  await pickRow(0);
  const undoMaybe = mock.route("POST", "/api/chats/c1/messages", () => ({ status: 504, body: { error: "maybe sent" } }));
  await enter();
  await quiet();
  undoMaybe();
  mock.take();
  await click(".composer-problem button");
  const restored = await sendIds();
  check("a text put back after an unclear send has its mentions", JSON.stringify(restored) === JSON.stringify(["u1"]), restored);

  // Bold keeps outer spaces outside its marks, and marks each line on its own: inside, or over two
  // lines, the server takes the marks as text and finds no mention.
  const notify = () => page.ev(() => {
    const said = document.querySelector(".composer-notify");
    return said.hidden ? "" : said.textContent;
  });
  const boldFirst = async (length) => {
    await page.ev((end) => document.querySelector(".composer-input").setSelectionRange(0, end), length);
    await key({ key: "b", code: "KeyB", ctrlKey: true });
  };
  await type("@an");
  await pickRow(0);
  const plainLine = await notify();
  await boldFirst(11);
  const spaced = [plainLine, await box(), await notify(), (await sendIds())?.join(), await notify()];
  check("a mention selected with its space is made bold and goes out", spaced.join("|") === "Will notify: Ann Other|**@Ann Other** |Will notify: Ann Other|u1|", spaced);
  await type("@sa");
  await pickRow(0);
  await boldFirst(5);
  const samBox = `${await box()}and @sa`;
  await typeAt(samBox, samBox.length);
  await pickRow(1);
  const sams = [await box(), (await sendIds())?.join()];
  check("a bold mention and one of the same name each keep their person", sams.join("|") === "**@Sam** and @Sam |s1,s2", sams);
  await type("@an");
  await pickRow(0);
  await typeAt(`${await box()}\n@be`, (await box()).length + 4);
  await pickRow(0);
  await boldFirst((await box()).length);
  const lines = [await box(), (await sendIds())?.join()];
  check("bold over two lines keeps the mention of each", lines.join("|") === "**@Ann Other** \n**@Ben Sample** |u1,u2", lines);

  // The picture of a `:name:` takes its closing colon along; another colon opens a mention.
  const glue = async (before) => {
    await type("@an");
    await pickRow(0);
    await page.ev((text) => {
      const input = document.querySelector(".composer-input");
      input.setRangeText(text, 0, 0, "end");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    }, before);
    return notify();
  };
  const glued = [await glue(":party:"), await glue("to:")];
  check("a mention glued to an emoji code is not promised", glued.join("|") === "|Will notify: Ann Other", glued);
  await type("one\u2028two");
  await boldFirst(7);
  check("Bold takes a line separator", (await box()) === "**one\u2028two**", await box());

  // The server is the last guard: a refused mention keeps text, picks and chips.
  await paste("kept.txt", "kept", "text/plain");
  await quiet();
  await type("@an");
  await pickRow(0);
  mock.take();
  const undoRefused = mock.route("POST", "/api/chats/c1/messages", () => ({ status: 400, body: { error: "mentions" } }));
  await enter();
  await quiet();
  undoRefused();
  const refused = [await box(), await chips(), await notify(), await page.ev(() => document.querySelector(".composer-problem").textContent)];
  const deleted = mock.take().some((call) => call.line.startsWith("DELETE"));
  await enter();
  await quiet();
  const complete = sends(mock.take())[0]?.body;
  check(
    "a refused mention keeps text, picks and chips, and says so",
    refused.join("|") === "@Ann Other |1|Will notify: Ann Other|Not sent: a mention could not be placed. Remove the formatting around it, or its @." && !deleted && complete?.mentions?.length === 1 && complete.uploads?.length === 1,
    [refused, deleted, complete],
  );

  // A reply mentions people too; an edit opens no list.
  const mode = (initialText) =>
    page.ev(async (text) => {
      const { app } = await import("/registry.js");
      app.composer.setMode({ title: "Mode", initialText: text ?? undefined, submit: async (payload) => void (window.modePayload = payload) });
    }, initialText);
  await mode(null);
  await type("sure @an");
  await pickRow(0);
  await enter();
  await quiet();
  const replied = await page.ev(() => window.modePayload.mentions?.map((mention) => mention.id).join());
  check("a reply takes its mentions along", replied === "u1", replied);
  await mode("old ");
  await type("old @an");
  await quiet();
  check("an edit opens no mention list", !(await seen(".composer-mentions .composer-suggest-row")));
  await key({ key: "Escape" });

  // The page the phone throws away: the picks come back with the draft, if it still says them.
  const reopen = async () => {
    await start();
    await openChat("c1");
    mock.take();
  };
  await type("@an");
  await pickRow(0);
  await reopen();
  const reloaded = [await box(), await notify(), (await sendIds())?.join()];
  check("mentions outlive a reload with their draft", reloaded.join("|") === "@Ann Other |Will notify: Ann Other|u1", reloaded);
  await reopen();
  check("and go with it", (await page.ev(() => JSON.parse(localStorage.getItem("rt.drafts")).picks.length)) === 0);
  const plant = (text, count) =>
    page.ev(([said, many]) => {
      const list = Array.from({ length: many }, (_, i) => ({ kind: "user", id: `p${i}`, text: "Ann Other", start: i * 11 }));
      localStorage.setItem("rt.drafts", JSON.stringify({ drafts: [["c1", said]], unsure: [], picks: [["c1", { text: said, list }]] }));
    }, [text, count]);
  await plant("Ann Other", 1);
  await reopen();
  check("a kept mention its draft no longer says is dropped", (await notify()) === "" && (await sendIds()) === undefined);
  await plant("@Ann Other ".repeat(21), 21);
  await reopen();
  const many = [(await notify()).endsWith("Only 20 mentions can be notified in one message."), (await sendIds())?.length];
  check("past 20 mentions the box says who is left out", many[0] && many[1] === 20, many);
  undoPeople();

  // GIFs.
  mock.route("GET", "/api/gifs", ({ url }) => {
    asked.push(`gif:${url.searchParams.get("q")}`);
    return { body: [GIF] };
  });
  mock.route("GET", "/api/fun-image", () => ({ headers: { "content-type": "image/svg+xml" }, body: TILE }));
  await click('.composer-button[data-button="fun"]');
  await page.until(() => document.querySelector(".composer-fun-gif") !== null);
  await click(".composer-fun-gif");
  await quiet();
  check("a GIF becomes a chip and sends nothing", (await chips()) === 1 && sends(mock.take()).length === 0 && !(await seen(".composer-fun")));
  await enter();
  await quiet();
  const gif = sends(mock.take())[0]?.body || {};
  check("the send carries the GIF", gif.objects?.[0]?.kind === "gif" && gif.objects[0].url === GIF.url && gif.text === "", gif);

  // Formatting.
  await click('.composer-button[data-button="format"]');
  check("the toggle shows the formatting row", await seen(".composer-format-row"));
  await type("make bold");
  await page.ev(() => document.querySelector(".composer-input").setSelectionRange(5, 9));
  await click(".composer-format-bold");
  check("Bold wraps the selection", (await box()) === "make **bold**", await box());
  await type("");
  await click(".composer-format-table");
  await click('.composer-table-cell[data-columns="3"][data-rows="2"]');
  const table = "|   |   |   |\n| --- | --- | --- |\n|   |   |   |";
  check("the table picker writes a Markdown table", (await box()) === table, await box());
  await type("");

  // Scheduled send.
  await page.send("Emulation.setTimezoneOverride", { timezoneId: "Asia/Kolkata" });
  const zones = [await page.ev(async () => (await import("/features/composer/schedule.js")).localRfc3339(new Date(2026, 11, 24, 9, 0)))];
  await page.send("Emulation.setTimezoneOverride", { timezoneId: "America/New_York" });
  zones.push(await page.ev(async () => (await import("/features/composer/schedule.js")).localRfc3339(new Date(2026, 6, 4, 18, 30, 5))));
  await page.send("Emulation.setTimezoneOverride", { timezoneId: "Asia/Kolkata" });
  check("the local time goes out with its offset", zones.join() === "2026-12-24T09:00:00+05:30,2026-07-04T18:30:05-04:00", zones);

  const scheduled = [];
  let unreadable = 0;
  mock.route("GET", "/api/chats/c1/scheduled", () => (unreadable-- > 0 ? { status: 502, body: { error: "teams" } } : { body: scheduled }));
  const scheduleIds = [];
  mock.route("POST", "/api/chats/c1/scheduled", ({ body }) => {
    scheduleIds.push(body.id);
    // The first try surely fails: the server would answer that id with the failure again.
    if (scheduleIds.length === 1) return { status: 502, body: { error: "not sent" } };
    // The second dies in the proxy: Teams may have it.
    if (scheduleIds.length === 2) {
      scheduled.push({ id: "s0", at: body.at, text: body.text, editable: true });
      unreadable = 1;
      return { status: 502, body: "<html>Bad gateway</html>" };
    }
    scheduled.push({ id: "s1", at: body.at, text: body.text, editable: true });
    scheduled.push({ id: "s2", at: body.at, text: "made in Teams, with a table", editable: false });
    return { status: 201, body: { id: "s1" } };
  });
  mock.route("DELETE", "/api/chats/c1/scheduled/s1", () => {
    scheduled.splice(0);
    return { status: 204 };
  });
  const rightClick = () =>
    page.ev(() => document.querySelector(".composer-send").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
  await rightClick();
  const blocked = await page.ev(() => [document.querySelector(".dialog-button.primary").disabled, document.querySelector(".composer-schedule-problem").textContent]);
  check("an empty box cannot be scheduled, and the dialog says why", blocked.join() === "true,Nothing to schedule yet", blocked);
  await click(".dialog-close");
  // A closed dialog leaves the page with its close event, a little later: the next one is not found before.
  await page.until(() => document.querySelector(".composer-schedule") === null);
  await type("see you tomorrow");
  await rightClick();
  const setTime = () => page.ev(() => {
    const tomorrow = new Date();
    tomorrow.setDate(tomorrow.getDate() + 1);
    const day = `${tomorrow.getFullYear()}-${String(tomorrow.getMonth() + 1).padStart(2, "0")}-${String(tomorrow.getDate()).padStart(2, "0")}`;
    for (const [selector, value] of [[".composer-schedule-date", day], [".composer-schedule-time", "10:00"]]) {
      const input = document.querySelector(selector);
      input.value = value;
      input.dispatchEvent(new Event("input"));
    }
    return `${day}T10:00:00+05:30`;
  });
  const wanted = await setTime();
  const words = await page.ev(() => document.querySelector(".composer-schedule-words").textContent);
  mock.take();
  await click(".dialog-button.primary");
  // The button takes no click until the answer is there.
  await page.until(() => document.querySelector(".dialog-problem")?.textContent !== "" && !document.querySelector(".dialog-button.primary").disabled);
  const stayed = await seen(".composer-schedule");
  mock.take();
  // The toast goes after 5 s: its text is kept when first seen. The list is read once the line says it could not be.
  await page.ev(() => (window.toastSaid = undefined));
  await click(".dialog-button.primary");
  await page.until(
    (maybe) => {
      window.toastSaid ??= document.querySelector(".toast")?.textContent;
      return window.toastSaid === maybe && !document.querySelector(".composer-schedule") && document.querySelector(".composer-scheduled-unread") !== null;
    },
    "This may already be scheduled. Check the list before trying again.",
  );
  check("a try that surely failed is tried again with a new id", stayed && scheduleIds.length === 2 && scheduleIds[0] !== scheduleIds[1], scheduleIds);
  const cut = [await seen(".composer-schedule"), await box(), await page.ev(() => window.toastSaid)];
  check(
    "after an unclear answer the dialog closes, the list is read again and the text stays",
    cut.join("|") === "false|see you tomorrow|This may already be scheduled. Check the list before trying again." && mock.take().some((call) => call.line === "GET /api/chats/c1/scheduled"),
    cut,
  );
  const lineSays = () => page.ev(() => document.querySelector(".composer-scheduled").textContent);
  const unread = await lineSays();
  await click(".composer-scheduled-unread button");
  await page.until(() => document.querySelector(".composer-scheduled").textContent === "1 scheduled message");
  const read = await lineSays();
  check("a list that could not be read says so, and Try again shows the message", unread === "Scheduled messages could not be loadedTry again" && read === "1 scheduled message", [unread, read]);
  unreadable = 1;
  await page.ev(async () => (await import("/features/composer/schedule.js")).refreshScheduled());
  const both = await lineSays();
  check("a later failure keeps the messages known", both === "1 scheduled messageScheduled messages could not be loadedTry again", both);
  scheduled.splice(0);

  // An emoji of the pack: the server refuses it, the dialog and the text stay.
  const undoEmoji = mock.route("POST", "/api/chats/c1/scheduled", () => ({ status: 400, body: { error: "custom emoji" } }));
  await rightClick();
  await setTime();
  await click(".dialog-button.primary");
  // The button takes no click until the answer is there.
  await page.until(
    (said) => document.querySelector(".composer-schedule-problem")?.textContent === said && !document.querySelector(".dialog-button.primary").disabled,
    "Custom emoji cannot go in a scheduled message.",
  );
  const emoji = [await page.ev(() => document.querySelector(".composer-schedule-problem")?.textContent), await box()];
  check("a custom emoji is refused with its reason and the text stays", emoji.join("|") === "Custom emoji cannot go in a scheduled message.|see you tomorrow", emoji);
  undoEmoji();
  await click(".dialog-button.primary");
  await page.until(
    () =>
      !document.querySelector(".composer-schedule") &&
      document.querySelector(".composer-input").value === "" &&
      document.querySelector(".composer-scheduled-line")?.textContent === "2 scheduled messages",
  );
  const posted = mock.take().filter((call) => call.line === "POST /api/chats/c1/scheduled").at(-1)?.body || {};
  check(
    "the dialog says the time in words and posts it with the offset",
    words.startsWith("Scheduled ") && /10:00/.test(words) && posted.at === wanted && posted.text === "see you tomorrow" && (await box()) === "",
    [words, posted],
  );
  const line = await page.ev(() => document.querySelector(".composer-scheduled-line:not([hidden])")?.textContent);
  check("the line counts the scheduled messages", line === "2 scheduled messages", line);
  await click(".composer-scheduled-line");
  const editing = await page.ev(() => [document.querySelectorAll(".composer-scheduled-edit").length, document.querySelector(".composer-scheduled-elsewhere")?.textContent]);
  check("only a plain scheduled message has Edit; another says to edit it in Teams", editing.join() === "1,Edit this in Teams", editing);
  await click(".composer-scheduled-edit");
  const undoEdit = mock.route("PATCH", "/api/chats/c1/scheduled/s1", () => ({ status: 400, body: { error: "custom emoji" } }));
  await type("now :party:");
  await enter();
  await page.until(() => document.querySelector(".composer-problem")?.textContent === "Custom emoji cannot go in a scheduled message.");
  undoEdit();
  const edited = [await box(), await page.ev(() => document.querySelector(".composer-problem").textContent)];
  check("so is one in an edit", edited.join("|") === "now :party:|Custom emoji cannot go in a scheduled message.", edited);
  await click(".mode-close");
  await click(".composer-scheduled-line");
  await click(".composer-scheduled-delete");
  // A confirm takes no click in its first moments (ui.js).
  await page.ev(() => new Promise((resolve) => setTimeout(resolve, 500)));
  await click(".dialog-button.danger");
  await page.until(() => document.querySelector(".composer-scheduled-line") === null && document.querySelector("dialog[open]") === null);
  await quiet();
  check("deleting one asks first, then deletes it", mock.take().some((call) => call.line === "DELETE /api/chats/c1/scheduled/s1") && !(await seen(".composer-scheduled-line")));
  await page.ev(() => document.querySelectorAll("dialog[open]").forEach((node) => node.close()));

  // Slash commands.
  await type("/short");
  check("a slash at the start lists the commands", (await seen(".composer-slash")) && (await page.ev(() => document.querySelector(".composer-slash .composer-suggest-label").textContent)) === "/shortcuts");
  await enter();
  await quiet();
  check("Enter in the list runs the command and sends nothing", (await seen(".composer-shortcuts, .dialog .dialog-text")) && (await box()) === "" && sends(mock.take()).length === 0);
  await page.ev(() => document.querySelectorAll("dialog[open]").forEach((node) => node.close()));
  await type("/giphy cats");
  await enter();
  await quiet();
  const search = await page.ev(() => document.querySelector(".composer-fun-search")?.value);
  check("/giphy searches GIFs", search === "cats" && asked.at(-1) === "gif:cats" && sends(mock.take()).length === 0, [search, asked]);
  await page.ev(() => document.querySelectorAll("dialog[open]").forEach((node) => node.close()));

  // Copilot.
  let rewrite = () => ({ body: { text: "Better words." } });
  mock.route("POST", "/api/chats/c1/rewrite", (call) => rewrite(call));
  const propose = async () => {
    await click('.composer-button[data-button="rewrite"]');
    await clickText(".menu-item", "Rewrite");
    await page.until(() => document.querySelector(".dialog-button.primary")?.disabled === false);
  };
  await type("bad words");
  await propose();
  await clickText(".dialog-button", "Cancel");
  check("Cancel keeps the text", (await box()) === "bad words");
  await propose();
  const action = mock.take().find((call) => call.line === "POST /api/chats/c1/rewrite")?.body;
  await click(".dialog-button.primary");
  check("Replace puts the proposal in the box", (await box()) === "Better words." && action?.action === "rewrite", [await box(), action]);

  // The phone.
  await page.size(390, 844, true);
  const row = await page.ev(() =>
    [...document.querySelectorAll(".composer-row .composer-button")].filter((node) => node.getClientRects().length > 0).map((node) => node.dataset.button),
  );
  await click('.composer-button[data-button="plus"]');
  const items = await page.ev(() => [...document.querySelectorAll(".menu-item")].map((node) => node.textContent));
  const wantedItems = ["Show Formatting options (Ctrl+Shift+X)", "Emoji, GIFs and Stickers", "Attach file", "Write with Copilot", "Schedule message"];
  check("on a phone the row has + only, and + has the rest", row.join() === "plus" && wantedItems.every((item) => items.includes(item)), [row, items]);
  await page.ev(() => document.querySelectorAll("dialog[open]").forEach((node) => node.close()));
  await page.size(1440, 900);

  rewrite = () => ({ status: 403, body: { error: "copilot off" } });
  await click('.composer-button[data-button="rewrite"]');
  await clickText(".menu-item", "Rewrite");
  await quiet();
  check("no Copilot licence hides the button", !(await seen('.composer-button[data-button="rewrite"]')) && (await seen(".toast")));
}
