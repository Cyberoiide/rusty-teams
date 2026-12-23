// What a message carries beside its body (web/features/message_content): subject, files, a
// forwarded message, Adaptive Cards, a link preview, a video that outlives a redraw, the viewer.
import { chat, text } from "../mock.mjs";

const CHAT = "c9";
const base = (id) => `/api/chats/${CHAT}/messages/${id}`;
const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGPIquoCAALAAW+sHdzgAAAAAElFTkSuQmCC",
  "base64",
);
const item = (element, more = {}) => ({ id: null, visible: true, separator: false, spacing: "default", ...element, ...more });
const words = (v, more = {}) =>
  item({ type: "text", spans: text(v), size: "default", bold: false, color: "default", subtle: false, wrap: true, max_lines: null, align: null, monospace: false, ...more });
const picture = (src, more = {}) =>
  item({ type: "image", src, alt: "", size: "medium", width: null, height: null, person: false, align: null, action: null, ...more });

const CARD = {
  items: [
    words("Release status", { size: "large", bold: true }),
    picture(`${base("m115")}/card-image?u=${encodeURIComponent("https://example.com/a.png")}`, { alt: "Chart" }),
    picture("https://example.com/raw.png", { size: "small" }),
    item({ type: "facts", facts: [{ title: "Owner", spans: text("Mara") }, { title: "Due", spans: text("Friday") }] }),
    item({
      type: "columns",
      style: "default",
      columns: [
        { width: "auto", style: "default", align_v: "top", items: [words("Left")], action: null },
        { width: "stretch", style: "emphasis", align_v: "center", items: [words("Right")], action: null },
      ],
    }),
    item({
      type: "table",
      header: true,
      grid: true,
      columns: [{ width: { weight: 1 } }, { width: { weight: 2 } }],
      rows: [
        { style: "default", cells: [{ style: "default", items: [words("Step")] }, { style: "default", items: [words("State")] }] },
        { style: "default", cells: [{ style: "default", items: [words("Build")] }, { style: "good", items: [words("Done")] }] },
      ],
    }),
    item({ type: "badge", text: "On track", style: "good", appearance: "filled", shape: "circular", size: "medium" }),
    item({ type: "progress", value: 60, color: "accent", label: "Progress" }),
    item({ type: "code", code: "let a = 1;\nlet b = 2;", language: "Rust", start_line: 10 }),
    item({ type: "container", style: "accent", align_v: "top", items: [words("Hidden details")], action: null }, { id: "details", visible: false }),
    item({ type: "fallback", text: "Chart not shown" }),
  ],
  actions: [
    { title: "Show details", kind: "toggle", targets: [{ id: "details", visible: null }], tooltip: null },
    { title: "Open site", kind: "open", url: "https://example.com/site", tooltip: null },
    { title: "Bad link", kind: "open", url: "javascript:alert(1)", tooltip: null },
    { title: "More", kind: "show", card: { items: [words("Nested text")], actions: [] }, tooltip: null },
    { title: "Submit", kind: "bot", tooltip: null },
  ],
};

function addChat(mock) {
  const files = chat(CHAT, "Project files");
  const at = (index, more) => Object.assign(files.messages[index], more);
  at(113, { subject: "Launch checklist", spans: text("Please check") });
  at(114, {
    spans: text("Two files"),
    files: [
      { name: "Roadmap.pptx", kind: "powerpoint", size: 2400000, url: "https://example.sharepoint.com/sites/demo/Roadmap.pptx" },
      { name: "Budget.xlsx", kind: "excel", size: null, url: "http://example.com/Budget.xlsx" },
    ],
  });
  at(115, { spans: [], cards: [CARD] });
  at(116, {
    spans: text("fyi"),
    forwarded: [{ sender_name: "Lea Lake", sender_id: "u9", at: new Date().toISOString(), state: "ready", spans: text("the original") }],
  });
  at(117, {
    spans: text("https://example.com/post"),
    link_preview: {
      url: "https://example.com/post",
      domain: "example.com",
      title: "A post",
      description: "What the post is about",
      image: `${base("m117")}/preview-image`,
      width: 1200,
      height: 630,
    },
  });
  at(118, {
    spans: [{ t: "img", src: `${base("m118")}/images/v1` }],
    images: [{ id: "v1", width: 640, height: 360, alt: null }],
    videos: [{ id: "v1", poster: `${base("m118")}/images/v1`, src: `${base("m118")}/videos/v1`, width: 640, height: 360 }],
  });
  at(119, {
    spans: [{ t: "img", src: `${base("m119")}/images/i1` }, ...text("two pictures"), { t: "img", src: `${base("m119")}/images/i2` }],
    images: [
      { id: "i1", width: 400, height: 300, alt: null },
      { id: "i2", width: 300, height: 400, alt: null },
    ],
  });
  mock.chats[CHAT] = files;
  const png = () => ({ headers: { "content-type": "image/png" }, body: PNG });
  mock.route("GET", /^\/api\/chats\/[^/]+\/messages\/[^/]+\/(?:images\/[^/]+|preview-image|card-image)$/, png);
  mock.route("GET", /^\/api\/chats\/[^/]+\/messages\/[^/]+\/videos\/[^/]+$/, () => ({ status: 503, body: { error: "sign in" } }));
  mock.route("GET", /^\/api\/chats\/[^/]+\/messages\/([^/]+)\/link$/, ({ params }) => ({
    body: { url: `https://teams.microsoft.com/l/message/${CHAT}/${params[0]}` },
  }));
  return files;
}

export default async function ({ mock, page, check, quiet, start, openChat }) {
  const files = addChat(mock);
  const ev = (code, ...values) => page.ev(code, ...values);
  const inCard = (code) => ev(`(() => { const card = document.querySelector(".message-content-card"); return (${code})(card); })()`);
  // A real key press: a key without text is a "rawKeyDown", as Chromium sends it.
  const key = async (keyName, code) => {
    for (const type of ["rawKeyDown", "keyUp"]) {
      await page.send("Input.dispatchKeyEvent", { type, key: keyName, code: keyName, windowsVirtualKeyCode: code });
    }
  };
  const clickText = (selector, words) =>
    ev((to, said) => [...document.querySelectorAll(to)].find((node) => node.textContent === said).click(), selector, words);

  await start();
  await openChat(CHAT);

  check("the subject is shown", (await ev(() => document.querySelector(".message-content-subject")?.textContent)) === "Launch checklist");

  const cards = await ev(() =>
    [...document.querySelectorAll(".message-content-file")].map((node) => [node.tagName, node.textContent, node.href || "", node.target || "", node.rel || ""]),
  );
  const [roadmap, budget] = cards;
  check(
    "a file card has its name, size and an https link",
    roadmap?.[0] === "A" &&
      roadmap[1] === "PPTRoadmap.pptxPowerPoint · 2.3 MB" &&
      roadmap[2] === "https://example.sharepoint.com/sites/demo/Roadmap.pptx" &&
      roadmap[3] === "_blank" &&
      roadmap[4] === "noopener noreferrer",
    roadmap,
  );
  check("a file with a non-https url has no link", budget?.[0] === "DIV" && budget[1] === "XLSBudget.xlsxExcel spreadsheet", budget);

  const forward = await ev(() => document.querySelector(".message-content-forward")?.textContent || "");
  check("a forward shows its sender and body", forward.startsWith("ForwardedLea Lake") && forward.endsWith("the original"), forward);

  const preview = await ev(() => {
    const link = document.querySelector("a.message-content-preview");
    return link && [link.href, link.target, link.textContent, link.querySelector("img")?.getAttribute("src")];
  });
  check(
    "a link preview links to its url",
    preview?.[0] === "https://example.com/post" && preview[1] === "_blank" && preview[2] === "A postWhat the post is aboutexample.com" && preview[3].endsWith("/preview-image"),
    preview,
  );

  const drawn = await inCard((card) => ({
    title: card.querySelector(".message-content-text")?.textContent,
    facts: [...card.querySelectorAll(".message-content-fact-title")].map((node) => node.textContent).join(),
    cells: [...card.querySelectorAll(".message-content-table th, .message-content-table td")].map((node) => node.textContent).join(),
    badge: card.querySelector(".message-content-badge")?.textContent,
    progress: card.querySelector(".message-content-progress > div")?.style.width,
    lines: card.querySelector(".code-numbers")?.textContent,
    pictures: [...card.querySelectorAll("img")].map((node) => node.getAttribute("src").startsWith("/api/")).join(),
    blank: card.querySelectorAll(".message-content-blank").length,
    fallback: card.querySelector(".message-content-fallback")?.textContent,
    hidden: card.textContent.includes("Hidden details"),
  }));
  check(
    "a card draws text, facts, table, badge, progress, code",
    drawn.title === "Release status" &&
      drawn.facts === "Owner,Due" &&
      drawn.cells === "Step,State,Build,Done" &&
      drawn.badge === "On track" &&
      drawn.progress === "60%" &&
      drawn.lines === "10\n11" &&
      drawn.fallback === "Chart not shown",
    drawn,
  );
  check("a card draws only proxied pictures, a box for the other", drawn.pictures === "true" && drawn.blank === 1, drawn);
  check("a hidden item is not shown", drawn.hidden === false);

  const actions = await inCard((card) =>
    [...card.querySelectorAll(".message-content-action")].map((node) => [node.textContent, node.tagName, node.disabled === true, node.getAttribute("href")]),
  );
  const action = (title) => actions.find(([said]) => said === title) || [];
  check("an open action is a link", action("Open site")[1] === "A" && action("Open site")[3] === "https://example.com/site", actions);
  check("a javascript: open action is not a link", action("Bad link")[1] === "BUTTON" && action("Bad link")[2] === true, actions);
  check(
    "Submit is disabled, with Open in Teams under the card",
    action("Submit")[2] === true && (await ev(() => document.querySelector(".message-content-card + .message-content-teams-link")?.textContent)) === "Open in Teams",
  );

  await clickText(".message-content-action", "Show details");
  await quiet();
  check("the toggle shows the hidden item", await inCard((card) => card.textContent.includes("Hidden details")));
  await clickText(".message-content-action", "More");
  await quiet();
  check("a show action opens its card", await inCard((card) => card.querySelector(".message-content-show")?.textContent === "Nested text"));
  await ev(async () => (await import("/registry.js")).app.conversation.redraw("m115"));
  check(
    "both stay after a redraw of the row",
    await inCard((card) => card.textContent.includes("Hidden details") && card.textContent.includes("Nested text")),
  );

  await ev(() => document.querySelector(".message-content-video").click());
  const playing = await ev(() => {
    window.kept = document.querySelector("video.message-content-player");
    window.oldRow = window.kept?.closest(".msg-row");
    return window.kept ? [window.kept.getAttribute("src"), window.kept.controls, window.kept.playsInline, window.kept.preload] : null;
  });
  check("a tap on play puts a video in place", playing?.join() === `${base("m118")}/videos/v1,true,true,metadata`, playing);
  check("a clip that cannot load offers Open in Teams", await page.until(() => document.querySelector(".message-content-video .message-content-teams-link") !== null));
  files.messages[118].edited = true;
  mock.tell({ type: "changed", chat: CHAT });
  await quiet();
  const kept = await ev(() => [
    !window.oldRow.isConnected,
    document.querySelector("video.message-content-player") === window.kept,
    window.kept.isConnected,
    window.kept.closest(".msg-row")?.textContent.includes("Edited"),
  ]);
  check("the same video stays when its row is drawn again", kept.join() === "true,true,true,true", kept);

  const viewer = () =>
    ev(() => {
      const dialog = document.querySelector("dialog.message-content-viewer[open]");
      const box = dialog?.getBoundingClientRect();
      return dialog && {
        counter: dialog.querySelector(".message-content-viewer-counter").textContent,
        src: dialog.querySelector(".message-content-viewer-picture").getAttribute("src"),
        download: dialog.querySelector("a[download]")?.getAttribute("href"),
        full: Math.round(box.width) === innerWidth && Math.round(box.height) === innerHeight,
      };
    });
  const openFirst = () => ev(() => [...document.querySelectorAll(".msg-row")].at(-1).querySelector("img.inline-image").click());
  await openFirst();
  const opened = await viewer();
  check(
    "a picture opens the viewer, without the video poster",
    opened?.counter === "1 of 2" && opened.src === `${base("m119")}/images/i1?edge=2048` && opened.download.endsWith(`${base("m119")}/images/i1`) && opened.full,
    opened,
  );
  await key("ArrowRight", 39);
  check("an arrow key moves to the next", (await viewer())?.src === `${base("m119")}/images/i2?edge=2048` && (await viewer()).counter === "2 of 2");
  await key("Escape", 27);
  // The dialog leaves the page on its "close" event, a task later.
  check("Escape closes the viewer", (await viewer()) === null && (await page.until(() => !document.querySelector(".message-content-viewer"))));

  await page.size(390, 844, true);
  await quiet();
  const fits = await ev(() => {
    const timeline = document.querySelector(".timeline");
    const parts = [...document.querySelectorAll(".message-content-card, .message-content-file, .message-content-preview, .message-content-video")];
    const out = parts.filter((node) => {
      const box = node.getBoundingClientRect();
      return box.left < 0 || box.right > innerWidth;
    });
    return [parts.length, out.map((node) => node.className), timeline.scrollWidth <= timeline.clientWidth];
  });
  check("on a phone every part fits the screen", fits[0] === 5 && fits[1].length === 0 && fits[2], fits);
  await openFirst();
  check("the viewer fills a phone", (await viewer())?.full === true);
  await ev(() => {
    const stage = document.querySelector(".message-content-viewer-stage");
    const at = (type, x) => stage.dispatchEvent(new PointerEvent(type, { bubbles: true, clientX: x, clientY: 400, pointerType: "touch" }));
    at("pointerdown", 300);
    at("pointerup", 80);
  });
  check("a swipe moves to the next", (await viewer())?.counter === "2 of 2");
  await ev(() => document.querySelector(".message-content-viewer-close").click());
  check("the close button closes it", (await viewer()) === null);

  await openChat("c1");
  await openChat(CHAT);
  const fresh = await ev(() => {
    const node = document.querySelector(".message-content-video");
    return [node !== null, !node?.contains(window.kept), document.querySelector("video.message-content-player") === null];
  });
  check("another chat lets the kept video go", fresh.join() === "true,true,true", fresh);
}
