// Teams and channels (web/features/channels): the list, posts as cards, Files and other tabs, the
// post and reply boxes with their drafts, marking read, notifications, live updates, the phone.
import { message, text } from "../mock.mjs";

const GENERAL = "19:general@thread.tacv2";
const DESIGN = "19:design@thread.tacv2";
const RANDOM = "19:random@thread.tacv2";
const PAGED = "19:paged@thread.tacv2";
const enc = encodeURIComponent;
const api = (id, rest = "") => `/api/channels/${enc(id)}${rest}`;
// Older than 3000 minutes, as demo data; one base, so a page's `oldest` is the next one's key.
const BASE = Date.now() - 4000 * 60000;
const at = (minutes) => new Date(BASE + minutes * 60000).toISOString();
const person = (name, id) => ({ sender_id: id, sender_name: name, own: false });

// Every page asks for the teams: none, unless a check has some.
export function routes(mock) {
  mock.route("GET", "/api/teams", () => ({ body: { teams: [] } }));
}

function post(id, minutes, { subject = null, replies = [], hidden = [], last = minutes } = {}) {
  return {
    root: message(0, { id, at: at(minutes), spans: text(`post ${id}`), ...person("Mara Lindqvist", "u-mara") }),
    subject,
    replies,
    reply_count: replies.length + hidden.length,
    hidden_repliers: hidden,
    last_at: at(last),
  };
}

const reply = (id, minutes, name) =>
  message(0, { id, at: at(minutes), spans: text(`reply ${id}`), ...person(name, `u-${name.split(" ")[0]}`) });

function data() {
  const notifications = { level: "feed", include_replies: false };
  const channel = (id, name, unread, mentions) => ({ id, name, unread, mentions, notifications: { ...notifications } });
  const replies = [reply("r2", 12, "Jonas Ortega"), reply("r3", 13, "Priya Nair"), reply("r4", 14, "Dana Demo")];
  return {
    teams: [
      {
        id: "team-harbor",
        name: "Harbor Crew",
        channels: [
          channel(GENERAL, "General", false, 0),
          channel(DESIGN, "Design", true, 2),
          channel(RANDOM, "Random", true, 0),
          channel(PAGED, "Paged", false, 0),
        ],
      },
    ],
    posts: {
      [GENERAL]: [
        post("p1", 10, { subject: "Launch week plan", replies, hidden: ["Lea Brandt"], last: 14 }),
        post("p2", 20),
      ],
      [DESIGN]: [post("p3", 5, { subject: "New icons" })],
      [RANDOM]: [],
    },
    // The thread of p1: root first, then the replies, oldest first.
    thread: () => [post("p1", 10).root, reply("r1", 11, "Lea Brandt"), ...replies],
    files: [
      { name: "Checklist.docx", url: "https://example.com/checklist", size: 2048, modified_at: at(1), modified_by: "Mara Lindqvist", folder: false },
      { name: "Assets", url: "https://example.com/assets", size: 0, modified_at: null, modified_by: null, folder: true },
      { name: "Local.xlsx", url: null, size: 10, modified_at: null, modified_by: null, folder: false },
    ],
    tabs: [
      { id: "t1", name: "Roadmap", url: "https://example.com/roadmap" },
      { id: "t2", name: "Plain", url: "http://example.com/plain" },
    ],
  };
}

// A channel of three pages: the newest holds only notices, the last one has p5 again, newer.
const PAGES = {
  "": { posts: [], more: true, oldest: at(30), newest: at(32) },
  [at(30)]: { posts: [post("p5", 25, { last: 26 }), post("p6", 22)], more: true, oldest: at(22) },
  [at(22)]: { posts: [post("p5", 25, { last: 28, subject: "Newer" }), post("p7", 21)], more: false, oldest: at(21) },
};

function serve(mock, state) {
  const channel = (id) => state.teams[0].channels.find((found) => found.id === id);
  const known = (answer) => (call) => (channel(call.params[0]) ? answer(call, channel(call.params[0])) : undefined);
  mock.route("GET", "/api/teams", () => ({ body: { teams: state.teams } }));
  mock.route("GET", /^\/api\/channels\/([^/]+)\/posts$/, known(({ params, url }) => {
    if (params[0] === PAGED) return { body: PAGES[url.searchParams.get("before") || ""] };
    const posts = [...state.posts[params[0]]].sort((a, b) => b.last_at.localeCompare(a.last_at));
    return { body: { posts, more: false, oldest: posts.at(-1)?.root.at ?? null } };
  }));
  mock.route("GET", /^\/api\/channels\/([^/]+)\/posts\/([^/]+)$/, known(({ params }) =>
    params[1] === "p1" ? { body: { subject: "Launch week plan", messages: state.thread() } } : { status: 404, body: { error: "not found" } },
  ));
  mock.route("POST", /^\/api\/channels\/([^/]+)\/sync$/, known(() => ({ body: { synced: true } })));
  mock.route("POST", /^\/api\/channels\/([^/]+)\/posts\/([^/]+)\/sync$/, known(() => ({ body: { synced: true } })));
  mock.route("POST", /^\/api\/channels\/([^/]+)\/read$/, known((call, found) => {
    Object.assign(found, { unread: false, mentions: 0 });
    return { status: 204 };
  }));
  mock.route("POST", /^\/api\/channels\/([^/]+)\/posts$/, known(({ params, body }) => {
    state.posts[params[0]].push(post(`n${body.id.slice(0, 6)}`, 60, { subject: body.subject || null }));
    return { status: 201, body: { id: "new" } };
  }));
  mock.route("POST", /^\/api\/channels\/([^/]+)\/posts\/([^/]+)\/replies$/, known(() => ({ status: 201, body: { id: "r9" } })));
  mock.route("PUT", /^\/api\/channels\/([^/]+)\/notifications$/, known(({ body }, found) => {
    found.notifications = body;
    return { status: 204 };
  }));
  mock.route("GET", /^\/api\/channels\/([^/]+)\/files$/, known(() => ({ body: { files: state.files } })));
  mock.route("GET", /^\/api\/channels\/([^/]+)\/tabs$/, known(() => ({ body: { tabs: state.tabs } })));
}

export default async function ({ mock, page, check, quiet, start, count }) {
  const state = data();
  serve(mock, state);
  const go = async (hash) => {
    await page.ev((to) => void (location.hash = to), hash);
    await quiet();
  };
  const seen = (selector) =>
    page.ev((to) => [...document.querySelectorAll(to)].some((node) => node.getClientRects().length > 0), selector);
  const lines = () => mock.take().map(({ line }) => line);
  const times = (taken, wanted) => taken.filter((line) => line === wanted).length;
  const typeIn = (selector, value) =>
    page.ev(
      ([to, typed]) => {
        const input = document.querySelector(to);
        input.value = typed;
        input.dispatchEvent(new Event("input"));
      },
      [selector, value],
    );
  const valueOf = (selector) => page.ev((to) => document.querySelector(to)?.value, selector);
  const click = (selector) => page.ev((to) => document.querySelector(to).click(), selector);
  const POST_BOX = ".channels-box .composer-input";
  const REPLY_BOX = ".channels-main .timeline ~ .composer .composer-input";

  await start();
  const item = await page.ev(() => {
    const node = document.querySelector('.rail a.rail-item[href="#/teams"]');
    return node && [node.textContent, Boolean(node.querySelector(".rail-dot"))];
  });
  check("the rail has Teams, with a dot for unread channels", item?.join() === "Teams,true", item);
  await page.ev(() => document.querySelector('.rail a.rail-item[href="#/teams"]').click());
  await quiet();
  check("it opens #/teams with the teams list", (await page.ev(() => location.hash)) === "#/teams" && (await seen(".channels-list")));
  const rows = await page.ev(() =>
    [...document.querySelectorAll(".channels-row")].map((row) => [
      row.querySelector(".channels-name").textContent,
      row.classList.contains("unread"),
      row.querySelector(".count-badge")?.textContent || "",
    ]),
  );
  check(
    "channels under their team, unread bold with a mention count",
    (await page.ev(() => document.querySelector(".channels-team-name").textContent)) === "Harbor Crew" &&
      JSON.stringify(rows) === JSON.stringify([["General", false, ""], ["Design", true, "2"], ["Random", true, ""], ["Paged", false, ""]]),
    rows,
  );
  const bold = await page.ev(() => getComputedStyle(document.querySelectorAll(".channels-name")[1]).fontWeight);
  check("an unread name is bold", Number(bold) >= 700, bold);

  mock.take();
  await go(`#/teams/${enc(GENERAL)}`);
  let taken = lines();
  check("a read channel is shown, synced and not marked read", taken.includes(`POST ${api(GENERAL, "/sync")}`) && !taken.includes(`POST ${api(GENERAL, "/read")}`), taken);
  const cards = await page.ev(() =>
    [...document.querySelectorAll(".channels-card")].map((card) => ({
      subject: card.querySelector(".channels-subject")?.textContent || "",
      link: card.querySelector(".channels-more-replies")?.textContent || "",
      href: card.querySelector(".channels-more-replies")?.getAttribute("href") || "",
      replies: card.querySelectorAll(".channels-replies .bubble").length,
      root: card.querySelector(".channels-root .body")?.firstChild.data,
    })),
  );
  check("post cards, newest activity first", cards.map(({ root }) => root).join() === "post p2,post p1", cards);
  const p1 = cards[1] || {};
  check("a card shows its subject and its shown replies", p1.subject === "Launch week plan" && p1.replies === 3, p1);
  check("the hidden replies are a link to the thread", p1.link === "1 reply from Lea" && p1.href === `#/teams/${enc(GENERAL)}/post/p1`, p1);
  const tabs = await page.ev(() =>
    [...document.querySelectorAll(".channels-main .tabs .tab")].map((tab) => [tab.textContent, tab.getAttribute("href"), tab.target, tab.rel]),
  );
  check(
    "tabs: Posts, Files, then the https tab only, opened apart",
    tabs.length === 3 && tabs[0][0] === "Posts" && tabs[1][0] === "Files" && tabs[2].join("|") === "Roadmap↗|https://example.com/roadmap|_blank|noopener noreferrer",
    tabs,
  );

  // Marking read.
  mock.take();
  await go(`#/teams/${enc(DESIGN)}`);
  taken = lines().filter((line) => line.startsWith("POST") || line.startsWith(`GET ${api(DESIGN, "/posts")}`));
  const reads = taken.filter((line) => line === `POST ${api(DESIGN, "/read")}`).length;
  check("an unread channel: stored posts, sync, posts again, then read once", reads === 1 && taken.indexOf(`POST ${api(DESIGN, "/sync")}`) === 1 && taken.at(-1) === `POST ${api(DESIGN, "/read")}`, taken);
  await page.until(() => !document.querySelectorAll(".channels-row")[1].classList.contains("unread"));
  check("the list then shows it read", !(await page.ev(() => document.querySelectorAll(".channels-row")[1].classList.contains("unread"))));
  mock.tell({ type: "changed", chat: DESIGN });
  await quiet();
  check("not again for the same posts", count(mock.take(), `POST ${api(DESIGN, "/read")}`) === 0);

  await go(`#/teams/${enc(GENERAL)}`);

  // The post box.
  check("the box opens from Post in channel", (await page.ev(() => document.querySelector(".channels-start > span:not(.avatar)").textContent)) === "Post in channel");
  await click(".channels-start");
  const label = await page.ev(() => document.querySelector(".channels-box .composer-send").textContent);
  check("its button names the channel", label === "Post to General", label);
  await typeIn(POST_BOX, "hello channel");
  await typeIn(".channels-subject-input", "Plan");
  mock.take();
  const kept = await page.ev((to) => {
    const event = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
    return document.querySelector(to).dispatchEvent(event);
  }, POST_BOX);
  await quiet();
  check("Enter makes a new line and does not post", kept && count(mock.take(), `POST ${api(GENERAL, "/posts")}`) === 0);
  let undo = mock.route("POST", api(GENERAL, "/posts"), () => ({ status: 502, body: { error: "not sent" } }));
  await click(".channels-box .composer-send");
  await quiet();
  undo();
  const failed = [await valueOf(POST_BOX), await valueOf(".channels-subject-input"), await page.ev(() => document.querySelector(".channels-box .composer-problem").textContent)];
  check("a post that failed keeps its text and subject", failed.join("|") === "hello channel|Plan|Not sent. Try again.", failed);
  mock.take();
  await click(".channels-box .composer-send");
  await quiet();
  const posted = mock.take().filter(({ line }) => line === `POST ${api(GENERAL, "/posts")}`);
  const body = posted[0]?.body || {};
  check(
    "the button posts once, with text, subject and id",
    posted.length === 1 && body.text === "hello channel" && body.subject === "Plan" && /^[0-9a-f]{32}$/.test(body.id),
    posted,
  );
  check(
    "then the box closes and the post shows",
    !(await seen(".channels-box")) && (await page.ev(() => document.querySelectorAll(".channels-card").length)) === 3,
  );

  // Drafts: one per channel, and the reply box has its own.
  await click(".channels-start");
  await typeIn(POST_BOX, "draft general");
  await go(`#/teams/${enc(DESIGN)}`);
  const other = [await seen(".channels-box"), await page.ev(() => document.querySelector(".channels-box .composer-send")?.textContent)];
  await go(`#/teams/${enc(GENERAL)}`);
  check("a draft stays with its channel", other.join() === "false,Post to Design" && (await seen(".channels-box")) && (await valueOf(POST_BOX)) === "draft general", other);

  mock.take();
  await go(`#/teams/${enc(GENERAL)}/post/p1`);
  taken = lines().filter((line) => line.includes("/posts/p1"));
  check("a thread is read, synced and read again", taken.join() === [`GET ${api(GENERAL, "/posts/p1")}`, `POST ${api(GENERAL, "/posts/p1/sync")}`, `GET ${api(GENERAL, "/posts/p1")}`].join(), taken);
  const thread = await page.ev(() => [
    document.querySelector(".channels-back")?.getAttribute("href"),
    document.querySelector(".channels-back")?.textContent,
    document.querySelectorAll(".channels-runway .bubble").length,
  ]);
  check("it shows the root and every reply, with a way back", thread.join() === `#/teams/${enc(GENERAL)},Back to channel,5`, thread);
  check("the reply box starts empty", (await valueOf(REPLY_BOX)) === "");
  await typeIn(REPLY_BOX, "a reply");
  await go(`#/teams/${enc(GENERAL)}`);
  check("the post draft is still there", (await valueOf(POST_BOX)) === "draft general");
  await go(`#/teams/${enc(GENERAL)}/post/p1`);
  check("and the reply draft too", (await valueOf(REPLY_BOX)) === "a reply");
  mock.take();
  await click(".channels-main .timeline ~ .composer .composer-send");
  await quiet();
  const replied = mock.take().filter(({ line }) => line.startsWith("POST") && line.includes("/replies"));
  check("a reply goes to the thread", replied.length === 1 && replied[0].line === `POST ${api(GENERAL, "/posts/p1/replies")}` && replied[0].body.text === "a reply", replied);

  undo = mock.route("POST", api(RANDOM, "/sync"), () => ({ body: { synced: false } }));
  await go(`#/teams/${enc(RANDOM)}`);
  undo();
  check("without a sync that worked, not read", count(mock.take(), `POST ${api(RANDOM, "/read")}`) === 0);
  check("an empty channel says so", (await page.ev(() => document.querySelector(".channels-note:not([hidden])")?.textContent)) === "No posts in this channel yet");

  await go(`#/teams/${enc(GENERAL)}`);
  state.teams[0].channels[2].unread = true;
  mock.take();
  await go(`#/teams/${enc(RANDOM)}/files`);
  taken = lines();
  check("the Files tab never marks read", taken.includes(`POST ${api(RANDOM, "/sync")}`) && !taken.includes(`POST ${api(RANDOM, "/read")}`), taken);
  const files = await page.ev(() =>
    [...document.querySelectorAll(".channels-file:not(.channels-file-head)")].map((row) => {
      const link = row.querySelector("a.channels-file-link");
      return [row.querySelector(".channels-file-name").textContent, link?.getAttribute("href") || "", link?.target || "", link?.rel || ""];
    }),
  );
  check(
    "Files lists the files, an https one as a link opened apart",
    files.length === 3 && files[0].join("|") === "Checklist.docx|https://example.com/checklist|_blank|noopener noreferrer" && files[2][1] === "",
    files,
  );
  const active = await page.ev(() => document.querySelector(".channels-main .tab.active")?.textContent);
  check("the Files tab is the active one", active === "Files", active);

  // Notifications.
  await go(`#/teams/${enc(GENERAL)}`);
  await page.ev(() => document.querySelector(".channels-row .channels-row-more").click());
  const lineup = await page.ev(() =>
    [...document.querySelectorAll(".menu .menu-item")].map((line) => [line.textContent, line.getAttribute("aria-checked")]),
  );
  check(
    "More options has the notification levels, the current one checked",
    JSON.stringify(lineup) ===
      JSON.stringify([["Banner and activity", "false"], ["Activity only", "true"], ["Off", "false"], ["Include thread replies", "false"]]),
    lineup,
  );
  mock.take();
  await page.ev(() => [...document.querySelectorAll(".menu .menu-item")].find((line) => line.textContent === "Off").click());
  await quiet();
  taken = mock.take();
  const put = taken.filter(({ line }) => line === `PUT ${api(GENERAL, "/notifications")}`);
  check("a level is PUT, then the list fetched again", put.length === 1 && put[0].body.level === "off" && put[0].body.include_replies === false && count(taken, "GET /api/teams") >= 1, taken);
  undo = mock.route("PUT", api(GENERAL, "/notifications"), () => ({ status: 503, body: { error: "teams not signed in" } }));
  await page.ev(() => document.querySelector(".channels-row .channels-row-more").click());
  await page.ev(() => [...document.querySelectorAll(".menu .menu-item")].find((line) => line.textContent === "Include thread replies").click());
  await quiet();
  undo();
  check("a change that failed says so", (await page.ev(() => document.querySelector(".toast")?.textContent)) === "Couldn't change notifications");

  // Live.
  state.posts[GENERAL].push(post("p4", 90));
  mock.take();
  mock.tell({ type: "changed", chat: GENERAL });
  await quiet();
  taken = lines();
  const shown = await page.ev(() => document.querySelector(".channels-card .channels-root .body")?.firstChild.data);
  check("a live change of the open channel fetches and shows its posts, without a sync", shown === "post p4" && !taken.includes(`POST ${api(GENERAL, "/sync")}`), [shown, taken]);

  // Pages that hold only notices, and a post that comes back on an older page.
  await go(`#/teams/${enc(PAGED)}`);
  const paged = await page.ev(() => [
    [...document.querySelectorAll(".channels-card .channels-root .body")].map((node) => node.firstChild.data),
    document.querySelector(".channels-card .channels-subject")?.textContent,
    [...document.querySelectorAll(".channels-note")].some((node) => !node.hidden && node.textContent.startsWith("No posts")),
  ]);
  check("an empty page with more loads the next, never No posts", !paged[2] && paged[0].length > 0, paged);
  check("a post on two pages is one card, the newer one, sorted by activity", paged[0].join() === "post p5,post p6,post p7" && paged[1] === "Newer", paged);
  mock.tell({ type: "changed", chat: PAGED });
  await quiet();
  const after = await page.ev(() => document.querySelectorAll(".channels-card").length);
  check("a live refresh keeps the posts of older pages", after === 3, after);

  // Away for long: the newest page starts after everything seen, so the pages between are read too.
  undo = mock.route("GET", api(PAGED, "/posts"), ({ url }) => {
    const before = url.searchParams.get("before");
    if (!before) return { body: { posts: [post("p11", 100)], more: true, oldest: at(100), newest: at(100) } };
    if (before === at(100)) return { body: { posts: [post("p10", 60)], more: true, oldest: at(33), newest: at(60) } };
    return before === at(33) ? { body: { ...PAGES[""], newest: at(32) } } : undefined;
  });
  mock.tell({ type: "changed", chat: PAGED });
  await quiet();
  undo();
  const caught = await page.ev(() => [...document.querySelectorAll(".channels-card .channels-root .body")].map((node) => node.firstChild.data));
  check("a page that does not reach what was seen starts over, with nothing missing", caught.join() === "post p11,post p10,post p5,post p6,post p7", caught);

  // Pages asked for before the Files tab shows its posts: none, a hidden pane has no height.
  await go(`#/teams/${enc(DESIGN)}`);
  mock.take();
  await go(`#/teams/${enc(PAGED)}/files`);
  taken = lines().filter((line) => line.includes("before="));
  check("a channel opened on Files loads no older posts", taken.length === 0, taken);
  await go(`#/teams/${enc(PAGED)}`);
  check("its Posts tab then does", (await page.ev(() => document.querySelectorAll(".channels-card").length)) === 3);

  // The list knows of a message the posts on the screen do not have.
  await go(`#/teams/${enc(DESIGN)}`);
  const design = state.teams[0].channels[1];
  Object.assign(design, { unread: true, at: at(200) });
  undo = mock.route("POST", api(DESIGN, "/sync"), () => ({ status: 502, body: { error: "teams" } }));
  mock.take();
  mock.tell({ type: "changed", chat: null });
  await quiet();
  undo();
  taken = lines();
  check(
    "a channel with a message not shown is synced, and not marked read when that fails",
    times(taken, `POST ${api(DESIGN, "/sync")}`) === 1 && times(taken, `POST ${api(DESIGN, "/read")}`) === 0,
    taken,
  );
  state.posts[DESIGN].push(post("p8", 200));
  await page.ev(() => document.querySelector(".channels-main .chat-notice .notice-action").click());
  await quiet();
  taken = lines();
  check("it is marked read once the message shows", times(taken, `POST ${api(DESIGN, "/read")}`) === 1 && (await page.ev(() => document.querySelector(".channels-card .channels-root .body").firstChild.data)) === "post p8", taken);

  // A long thread, read further up.
  const thread0 = state.thread;
  state.thread = () => [...thread0(), ...Array.from({ length: 60 }, (_, i) => reply(`long${i}`, 100 + i, "Lea Brandt"))];
  await go(`#/teams/${enc(GENERAL)}/post/p1`);
  const end = await page.ev(() => {
    const scroll = document.querySelector(".channels-main .timeline");
    const atEnd = scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight < 8;
    scroll.scrollTop = 100;
    return atEnd;
  });
  mock.tell({ type: "changed", chat: GENERAL });
  await quiet();
  const top = await page.ev(() => document.querySelector(".channels-main .timeline").scrollTop);
  check("a thread opens at its end, and a change leaves the reader where they are", end && top === 100, [end, top]);

  // The phone.
  await page.size(390, 844, true);
  await go("#/teams");
  check("a phone shows the list alone", (await seen(".channels-list")) && !(await seen(".channels-main")));
  await go(`#/teams/${enc(GENERAL)}`);
  const back = await page.ev(() => {
    const link = document.querySelector(".channels-main .back-link");
    return link && link.getClientRects().length > 0 && link.getAttribute("href");
  });
  check("then the channel alone, with a way back", back === "#/teams" && !(await seen(".channels-list")) && (await seen(".channels-card")), back);
  await page.size(1440, 900);
}
