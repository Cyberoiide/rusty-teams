// The Mail tab (features/mail/): folders, a folder's mail and one mail, over invented mail. It only
// reads, and a hostile mail's HTML stays in its sandboxed frame: no script, no picture, no form,
// no refresh and no stylesheet of it reaches the server, and the app's page is left alone.
import { sleep } from "../browser.mjs";

const INBOX = "AAMk+in/box==";
const HOSTILE = "m/0+hostile";
const HOUR = 3600000;
const NOW = Date.now();
const FOLDERS = [
  { id: INBOX, name: "Inbox", wellKnown: "inbox", unread: 3, total: 30 },
  { id: "f-drafts", name: "Drafts", wellKnown: "drafts", unread: 0, total: 1 },
  { id: "f-sent", name: "Sent Items", wellKnown: "sentitems", unread: 0, total: 4 },
  { id: "f-projects", name: "Projects", wellKnown: null, unread: 0, total: 0 },
  { id: "f-projects/q1", name: "Q1", wellKnown: null, unread: 0, total: 2, parent: "f-projects" },
];
const HOSTILE_BODY = [
  "<!doctype html><html><head>",
  '<meta http-equiv="refresh" content="0;url=/api/mail-hostile/refresh">',
  '<link rel="stylesheet" href="/api/mail-hostile/css">',
  "</head><body><p>Hello</p>",
  '<script>fetch("/api/mail-hostile/script"); parent.document.title = "pwned";</script>',
  `<img src="/api/mail-hostile/onerror-target" onerror="fetch('/api/mail-hostile/onerror')">`,
  '<img src="/api/mail-hostile/pixel">',
  '<form action="/api/mail-hostile/form" method="post"><input type="password" name="pw"><button>Go</button></form>',
  "<script>document.forms[0].submit()</script>",
  "</body></html>",
].join("");
const BODY_HEADERS = {
  "content-type": "text/html; charset=utf-8",
  "content-security-policy":
    "sandbox allow-popups allow-popups-to-escape-sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:; form-action 'none'; frame-ancestors 'self'",
  "referrer-policy": "no-referrer",
};

// Mail `i` of the inbox, newest first, an hour apart. The first is the hostile one.
function mail(i) {
  return {
    id: i === 0 ? HOSTILE : `m${i}`,
    subject: i === 0 ? "<b>x</b> Quarterly" : `Subject ${i}`,
    from: { name: i === 0 ? "<i>Eve</i> Example" : `Sender ${i}`, address: `sender${i}@example.invalid` },
    received: new Date(NOW - i * HOUR).toISOString(),
    preview: i === 0 ? "<img src=/api/mail-hostile/preview>" : `Preview ${i}`,
    isRead: i >= 3,
    hasAttachments: i === 0,
  };
}
const INBOX_MAIL = Array.from({ length: 30 }, (_, i) => mail(i));

function routes(mock) {
  mock.route("GET", "/api/mail/message", ({ url }) => {
    const id = url.searchParams.get("id");
    const found = INBOX_MAIL.find((entry) => entry.id === id);
    if (!found) return { status: 404, body: { error: "not found" } };
    const attachments =
      id === HOSTILE
        ? [
            { id: "a/1", name: "report<script>.pdf", size: 2048, contentType: "application/pdf", inline: false, file: true },
            { id: "a2", name: "Forwarded item", size: 300, contentType: null, inline: false, file: false },
            { id: "a3", name: "logo.png", size: 100, contentType: "image/png", inline: true, file: true },
          ]
        : [];
    return {
      body: {
        ...found,
        to: [{ name: "Dana Demo", address: "dana@example.invalid" }],
        cc: id === HOSTILE ? [{ name: "", address: "cc@example.invalid" }] : [],
        attachments,
      },
    };
  });
  mock.route("GET", "/api/mail/folders", () => ({ body: { folders: FOLDERS } }));
  mock.route("GET", "/api/mail", ({ url }) => {
    const folder = url.searchParams.get("folder");
    const before = url.searchParams.get("before");
    const all = folder === INBOX || folder === "inbox" ? INBOX_MAIL : [];
    const older = before ? all.filter((entry) => entry.received < before) : all;
    return { body: { messages: older.slice(0, 25), more: older.length > 25 } };
  });
  mock.route("GET", "/api/mail/body", ({ url }) => ({
    headers: BODY_HEADERS,
    body: url.searchParams.get("id") === HOSTILE ? HOSTILE_BODY : "<!doctype html><p>Plain mail</p>",
  }));
}

export default async function ({ mock, page, check, quiet, start }) {
  routes(mock);
  const calls = [];
  const lines = () => (calls.push(...mock.take()), calls.map((call) => call.line));
  const ev = (code, ...values) => page.ev(code, ...values);
  const seen = (selector) =>
    ev((to) => [...document.querySelectorAll(to)].some((node) => node.getClientRects().length > 0), selector);
  const go = async (hash) => {
    await ev((to) => void (location.hash = to), hash);
    await quiet();
  };
  const click = async (selector) => {
    await ev((to) => document.querySelector(to).click(), selector);
    await quiet();
  };

  await start();
  const labels = await ev(() => [...document.querySelectorAll(".rail .rail-label")].map((node) => node.textContent));
  check("the rail has Mail after the others", labels.at(-1) === "Mail" && labels.indexOf("Chat") < labels.indexOf("Mail"), labels);

  await go("#/mail");
  const folders = await ev(() =>
    [...document.querySelectorAll(".mail-folder")].map((node) => [node.querySelector(".mail-folder-name").textContent, node.querySelector(".mail-folder-count")?.textContent || ""]),
  );
  check("the folders show, the inbox with its unread count", JSON.stringify(folders) === JSON.stringify([["Inbox", "3"], ["Drafts", ""], ["Sent Items", ""], ["Projects", ""], ["Q1", ""]]), folders);
  check("a subfolder is drawn as one", (await ev(() => document.querySelector('.mail-folder[data-id="f-projects/q1"]')?.classList.contains("mail-subfolder"))) === true);
  check("the rail counts the inbox's unread mail", (await ev(() => [...document.querySelectorAll(".rail .rail-item")].at(-1).querySelector(".rail-badge")?.textContent)) === "3");
  check("the inbox opens by itself", (await ev(() => document.querySelectorAll(".mail-row").length)) === 25 && (await seen(".mail-empty")));

  await click(".mail-folder");
  const rows = await ev(() => [...document.querySelectorAll(".mail-row")].map((node) => node.getAttribute("href")));
  check("opening the inbox lists its mail", rows.length === 25 && rows[1] === `#/mail/${encodeURIComponent(INBOX)}/m1`, rows.slice(0, 2));
  check("the folder is selected", await ev(() => document.querySelector(".mail-folder.mail-selected .mail-folder-name")?.textContent === "Inbox"));
  const first = await ev(() => {
    const row = document.querySelector(".mail-row");
    return [row.classList.contains("mail-unread"), row.querySelector(".mail-sender").textContent, row.querySelector(".mail-row-subject").textContent, row.querySelector(".mail-preview").textContent];
  });
  check("mail text goes in as text", first.join("|") === "true|<i>Eve</i> Example|<b>x</b> Quarterly|<img src=/api/mail-hostile/preview>", first);

  lines();
  await click(".mail-more");
  const asked = lines().filter((line) => line.startsWith("GET /api/mail?")).at(-1);
  const before = new URLSearchParams(asked?.split("?")[1]).get("before");
  check("Load more asks with before", before === INBOX_MAIL[24].received, asked);
  check("and adds the rest", (await ev(() => document.querySelectorAll(".mail-row").length)) === 30 && !(await seen(".mail-more")));

  // What the frame refuses, Chromium logs as security errors of the page: that is the sandbox at work,
  // and the checks below see that nothing got through.
  await page.send("Log.disable");
  const title = await ev(() => document.title);
  await click(".mail-row");
  const address = await ev(() => location.hash);
  const frame = await ev(() => {
    const node = document.querySelector(".mail-frame");
    return node && [node.getAttribute("sandbox"), node.getAttribute("referrerpolicy"), node.getAttribute("src"), node.title, node.hasAttribute("srcdoc")];
  });
  check("the hostile mail is in a sandboxed frame", JSON.stringify(frame) === JSON.stringify(["allow-popups allow-popups-to-escape-sandbox", "no-referrer", `/api/mail/body?${new URLSearchParams({ id: HOSTILE })}`, "Message body", false]), frame);
  await page.until(() => document.querySelector(".mail-frame").contentWindow !== null);
  await sleep(1000);
  await quiet();
  const hostile = lines().filter((line) => line.includes("/api/mail-hostile/"));
  check("nothing of the mail's HTML reached the server", hostile.length === 0, hostile);
  check("the app's title and address are unchanged", (await ev(() => document.title)) === title && (await ev(() => location.hash)) === address);
  await page.send("Log.clear");
  await page.send("Log.enable");
  check("the open mail is selected", await ev(() => document.querySelector(".mail-row.mail-selected")?.dataset.id === "m/0+hostile"));
  const shown = await ev(() => [document.querySelector(".mail-subject").textContent, document.querySelector(".mail-from").textContent, document.querySelector(".mail-main b, .mail-main i, .mail-main img, .mail-main script") === null]);
  check("its subject and sender are text", shown.join("|") === "<b>x</b> Quarterly|<i>Eve</i> Example|true", shown);
  const files = await ev(() =>
    [...document.querySelectorAll(".mail-attachment")].map((node) => [node.tagName, node.getAttribute("href"), node.hasAttribute("download"), node.querySelector(".mail-attachment-name").textContent]),
  );
  const link = `/api/mail/attachment?${new URLSearchParams({ id: HOSTILE, aid: "a/1" })}`;
  check(
    "a file is a download link, an attached item is only its name, inline pictures are not listed",
    JSON.stringify(files) === JSON.stringify([["A", link, true, "report<script>.pdf"], ["SPAN", null, false, "Forwarded item"]]),
    files,
  );

  const writes = lines().filter((line) => !line.startsWith("GET ") && line.includes("/api/mail"));
  check("the page never writes to /api/mail", writes.length === 0, writes);

  await page.size(390, 844, true);
  await go("#/mail");
  const one = async () => [await seen(".mail-folders"), await seen(".mail-list"), await seen(".mail-reader")].join();
  check("a phone shows the folders alone", (await one()) === "true,false,false");
  await click(".mail-folder");
  check("then the folder's mail alone", (await one()) === "false,true,false");
  await click(".mail-row:nth-child(2)");
  check("then the mail alone", (await one()) === "false,false,true" && (await seen(".mail-frame")));
  const wide = await ev(() => document.documentElement.scrollWidth <= innerWidth);
  check("with nothing wider than the phone", wide);
  await click(".mail-reader .back-link");
  check("its back link goes to the folder", (await one()) === "false,true,false");
  await click(".mail-list .back-link");
  check("and the folder's to the folders", (await one()) === "true,false,false");
}
