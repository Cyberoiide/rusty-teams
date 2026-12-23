// The calendar (features/calendar): what it shows on which day, also where the clock changes, that
// looking at it writes nothing, and that an answer or a new event goes out once, on its own tap.
const JOIN = "https://teams.microsoft.com/l/meetup-join/19%3ameeting_demo%40thread.v2/0?context=%7b%7d";
const HOSTILE = "<img src=x onerror=window.pwned=1>";
const BERLIN = "Europe/Berlin";
const NOW = "2026-12-23T10:20:00+01:00";
const HOUR = 64;
const ARMED_MS = 450;

// The page's clock starts at `now`, and `ahead` moves it; its intervals are kept in `timers`, for a
// check to run them.
const shim = (now) => `(() => {
  const Real = Date;
  window.ahead = Real.parse("${now}") - Real.now();
  window.Date = class extends Real {
    constructor(...parts) { if (parts.length) super(...parts); else super(Real.now() + ahead); }
    static now() { return Real.now() + ahead; }
  };
  window.timers = [];
  const set = window.setInterval;
  window.setInterval = (run, ms) => (timers.push({ run, ms }), set(run, ms));
})()`;

let made = 0;
function event(subject, start, end, more = {}) {
  made += 1;
  return {
    id: `e${made}`, uid: `uid-${made}`, master: null, subject,
    start: new Date(start).toISOString(), end: new Date(end).toISOString(),
    all_day: false, first_day: null, end_day: null, cancelled: false, online: false, join_url: null,
    organizer: { name: "Mara Lindqvist", mail: "mara@example.com" }, response: "accepted", can_respond: true,
    show_as: "busy", location: null, series: false, ...more,
  };
}
const allDay = (subject, first, end, more = {}) =>
  event(subject, `${first}T00:00Z`, `${end}T00:00Z`, { all_day: true, first_day: first, end_day: end, ...more });
const december = (subject, day, from, to, more) => event(subject, `2026-12-${day}T${from}:00+01:00`, `2026-12-${day}T${to}:00+01:00`, more);
const DETAILS = { location: null, join_url: null, organizer: null, series: false, master: null, attendees: [], body: [], zone: null };
const PEOPLE = [
  { id: "p1", name: "Alex Kim", mail: "alex.kim@example.com", title: "Designer" },
  { id: "p2", name: "Alex Kim", mail: "akim2@example.com", title: null },
  { id: "p3", name: "Alexandra Room", mail: null, title: null },
];

export default async function ({ mock, page, check, quiet, hold, start }) {
  let events = [];
  let details = {};
  let list = () => ({ body: { events } });
  let search = () => ({ body: { people: PEOPLE } });
  let create = () => ({ status: 201, body: { id: "new" } });
  let respond = () => ({ status: 201, body: { id: "new" } });
  mock.route("GET", "/api/calendar", (call) => list(call));
  mock.route("GET", "/api/calendar/event", () => ({ body: { ...DETAILS, ...details } }));
  mock.route("GET", "/api/people", (call) => search(call));
  // As send_once: a repeated id gets the answer of the first, a "not sent" too.
  const once = (answer) => {
    const known = new Map();
    return (call) => {
      if (!known.has(call.body.id)) known.set(call.body.id, Promise.resolve(answer(call)));
      return known.get(call.body.id);
    };
  };
  mock.route("POST", "/api/calendar", once((call) => create(call)));
  mock.route("POST", "/api/calendar/response", once((call) => respond(call)));

  const wait = (ms) => page.ev((time) => new Promise((resolve) => setTimeout(resolve, time)), ms);
  const go = async (hash) => {
    await page.ev((to) => void (location.hash = to), hash);
    await quiet();
  };
  let script = null;
  async function at(zone, now, stored = {}) {
    await page.send("Emulation.setTimezoneOverride", { timezoneId: zone });
    if (script) await page.send("Page.removeScriptToEvaluateOnNewDocument", { identifier: script });
    script = (await page.send("Page.addScriptToEvaluateOnNewDocument", { source: shim(now) })).identifier;
    await start();
    await page.ev((kept) => {
      localStorage.clear();
      for (const [key, value] of Object.entries(kept)) localStorage.setItem(key, value);
    }, stored);
    await start();
    await go("#/calendar");
  }
  const lines = () => mock.take().filter(({ line }) => line !== "SOCKET");
  const writes = () => lines().filter(({ line }) => !/^(GET|HEAD) /.test(line));
  // A browser repeats a request when its connection breaks, under the same id: that is one try.
  const tried = (calls) => new Set(calls.filter(({ line }) => line.startsWith("POST")).map(({ body }) => body.id)).size;
  const loads = () => lines().filter(({ line }) => line.startsWith("GET /api/calendar?"));
  const seen = (selector) =>
    page.ev((to) => [...document.querySelectorAll(to)].some((node) => node.getClientRects().length > 0), selector);
  const texts = (selector) => page.ev((to) => [...document.querySelectorAll(to)].map((node) => node.textContent), selector);
  const text = async (selector) => (await texts(selector))[0] ?? null;
  // The first `selector` with this text in it.
  const click = async (selector, label = "") => {
    await page.ev(([to, said]) => {
      const node = [...document.querySelectorAll(to)].find((one) => one.textContent.includes(said));
      if (!node) throw new Error(`no ${to} with ${said}`);
      node.click();
    }, [selector, label]);
  };
  const press = async (selector, label) => {
    await click(selector, label);
    await quiet();
  };
  const view = async (name) => {
    await click(".calendar-button[aria-haspopup]");
    await press(".menu-item", name);
  };
  const title = () => text(".calendar-title");
  const close = () => page.ev(() => document.querySelectorAll("dialog[open]").forEach((node) => node.close()));
  const isOpen = () => seen("dialog[open]");
  const toast = () => text(".toast");
  const reload = async () => {
    mock.tell({ type: "calendar", data: {} });
    await wait(350);
    await quiet();
  };
  const layout = (code, ...values) =>
    page.ev(`(async (...values) => (${code})(await import(location.origin + "/features/calendar/layout.js"), ...values))(${values.map((value) => JSON.stringify(value)).join()})`);
  // The blocks of the hour grid: `{ day, subject, top, height, left, right }`.
  const blocks = () =>
    page.ev(() =>
      [...document.querySelectorAll(".calendar-block")].map((node) => {
        const column = node.closest(".calendar-column");
        const [box, around] = [node.getBoundingClientRect(), column.getBoundingClientRect()];
        const subject = node.querySelector("b").textContent;
        return { day: column.dataset.day, subject, top: box.top - around.top, height: box.height, left: box.left, right: box.right };
      }),
    );
  const near = (a, b) => Math.abs(a - b) < 1;

  // Where it stands, and that looking writes nothing.
  const standup = december("Standup", 23, "09:00", "09:15", { join_url: JOIN, online: true, series: true, master: "m1" });
  // Graph ids hold `/`, `+` and `=`.
  const review = december("Design review", 23, "10:00", "11:00", { id: "AAMk/r+v==", join_url: JOIN, response: "none", location: "Room 4" });
  events = [
    standup,
    review,
    december("Tentative one", 22, "10:00", "11:00", { response: "tentative", show_as: "tentative" }),
    december("Not going", 24, "10:00", "11:00", { response: "declined" }),
    event("Night shift", "2026-12-23T22:00:00+01:00", "2026-12-24T02:00:00+01:00"),
    december("Until midnight", 25, "22:00", "23:00", { end: "2026-12-25T23:00:00.000Z" }),
    allDay("Release week", "2026-12-21", "2026-12-24"),
    december("Called off", 22, "14:00", "15:00", { cancelled: true, can_respond: false, join_url: JOIN }),
    ...["A", "B", "C", "D", "E"].map((name, index) => december(`Part ${name}`, 15, `1${index}:00`, `1${index}:30`)),
  ];
  mock.take();
  await at(BERLIN, NOW);
  check("a desktop opens the week, from the rail", (await title()) === "December 21-27, 2026" && (await text(".rail-item.active .rail-label")) === "Calendar", await title());
  check("the view is not in the address", (await page.ev(() => location.hash)) === "#/calendar");
  const asked = loads().at(-1)?.line;
  check("it asks for local midnights", asked === `GET /api/calendar?from=${encodeURIComponent("2026-12-21T00:00:00+01:00")}&to=${encodeURIComponent("2026-12-28T00:00:00+01:00")}`, asked);
  const placed = await blocks();
  const on = (subject) => placed.filter((block) => block.subject === subject);
  check("a block stands at its time", near(on("Standup")[0].top, 9 * HOUR) && near(on("Design review")[0].height, HOUR - 2), on("Standup"));
  const night = on("Night shift");
  check(
    "an event over midnight is on both days, cut off",
    night.map(({ day }) => day).join() === "2026-12-23,2026-12-24" && near(night[0].top, 22 * HOUR) && near(night[1].top, 0) && near(night[1].height, 2 * HOUR - 2),
    night,
  );
  check("one that ends at midnight is not on the next day", on("Until midnight").length === 1);
  check("a declined event is not in the week", on("Not going").length === 0);
  const bar = await page.ev(() => {
    const [box, ...cells] = [document.querySelector(".calendar-all-day .calendar-bar"), ...document.querySelectorAll(".calendar-day-head")].map((node) => node.getBoundingClientRect());
    return [box.left - cells[0].left, cells[2].right - box.right];
  });
  check("an all-day event is one bar over its days", bar.every((gap) => gap >= 0 && gap < 5), bar);
  const nowLine = await page.ev(() => {
    const line = document.querySelector(".calendar-now.today");
    return [line.closest(".calendar-column").dataset.day, parseFloat(line.style.top)];
  });
  check("the now line", nowLine[0] === "2026-12-23" && Math.abs(nowLine[1] - (10 + 20 / 60) * HOUR) < 4, nowLine);
  const scrolled = () => page.ev(() => document.querySelector(".calendar-scroll").scrollTop);
  const first = await scrolled();
  await page.ev(() => void (document.querySelector(".calendar-scroll").scrollTop = 100));
  await wait(50);
  events = [...events, december("Brand new", 21, "03:00", "04:00")];
  await reload();
  check("a refresh shows what is new and does not scroll", first > 300 && (await scrolled()) === 100 && (await blocks()).some(({ subject }) => subject === "Brand new"), [first, await scrolled()]);
  events = events.slice(0, -1);

  mock.take();
  await view("Agenda");
  const agenda = () => page.ev(() => [...document.querySelectorAll(".calendar-agenda-day")].map((day) => [day.firstChild.textContent, ...[...day.querySelectorAll(".calendar-agenda-row")].map((row) => [row.querySelector(".calendar-agenda-time").textContent, row.querySelector(".calendar-agenda-subject").textContent, row.querySelector(".calendar-agenda-answer")?.textContent || "", row.classList.contains("over")].join("|"))]));
  const days = await agenda();
  check("the agenda has seven days from today", (await title()) === "December 23-29, 2026" && days.map(([name]) => name).join(";") === "Today;Tomorrow;Fri, Dec 25", days);
  check(
    "its rows: all-day first, then times, the answer, what is over",
    days[0].slice(1).join(";") === "All day|Release week|Accepted|false;09:00 - 09:15|Standup|Accepted|true;10:00 - 11:00|Design review|Respond|false;From 22:00|Night shift|Accepted|false",
    days[0],
  );
  check("the next day has the rest, and what was declined", days[1].slice(1).join(";") === "Until 02:00|Night shift|Accepted|false;10:00 - 11:00|Not going|Declined|false", days[1]);
  await press(".calendar-button.square:nth-of-type(3)");
  check("a week without events says so", (await title()) === "December 30, 2026 - January 5, 2027" && (await text(".calendar-empty")) === "No events in these seven days.", await title());
  await press(".calendar-button.outline");
  await view("Month");
  const month = () => page.ev(() => [document.querySelectorAll(".calendar-month-cell").length, ...[...document.querySelectorAll("[data-day='2026-12-15'] .calendar-bar, [data-day='2026-12-15'] .calendar-month-more")].map((node) => node.textContent)]);
  const cells = await month();
  check("a month: 42 days, three lines, the rest counted", (await title()) === "December 2026" && cells.join() === "42,10:00Part A,11:00Part B,12:00Part C,+2 more", cells);
  const nextDay = await page.ev(() => [...document.querySelectorAll("[data-day='2026-12-24'] .calendar-bar")].map((node) => node.textContent));
  check("the day after an event over midnight does not show its start", nextDay.join() === "Night shift", nextDay);
  await press("[data-day='2026-12-15'] .calendar-bar", "Part B");
  check("an event in it opens its details", (await text(".dialog-title")) === "Part B");
  await close();
  await page.ev(() => document.querySelector("[data-day='2026-12-15'] .calendar-month-day").focus());
  for (const type of ["keyDown", "keyUp"]) await page.send("Input.dispatchKeyEvent", { type, key: "Enter", code: "Enter", text: "\r", windowsVirtualKeyCode: 13 });
  await quiet();
  check("its day opens the day view, also by keyboard", (await title()) === "December 15, 2026" && (await blocks()).length === 5, await title());
  check("the steps are named by the view", (await page.ev(() => [...document.querySelectorAll(".calendar-button.square")].map((node) => node.getAttribute("aria-label")).join())) === "Go to previous day,Go to next day");
  await press(".calendar-button.square");
  await press(".calendar-button.outline");
  await page.ev(() => {
    for (const node of document.querySelectorAll(".calendar-view button")) {
      node.focus();
      node.dispatchEvent(new MouseEvent("mouseover", { bubbles: true }));
    }
  });
  await press(".calendar-block-open", "Design review");
  await close();
  await quiet();
  const looked = writes();
  check("looking around writes nothing", looked.length === 0, looked);
  check("the chosen view is kept", (await page.ev(() => localStorage.getItem("rt.calendar.view"))) === "day");

  // Loading.
  await view("Week");
  const late = hold();
  const onTime = list;
  list = ({ url }) => (url.searchParams.get("from").startsWith("2026-12-28") ? late.held : onTime());
  await click(".calendar-button.square:nth-of-type(3)");
  await quiet(1);
  await click(".calendar-button.square");
  await quiet(1);
  late.release({ body: { events: [december("From another week", 23, "12:00", "13:00")] } });
  await quiet();
  check("a late answer of another range is dropped", (await title()) === "December 21-27, 2026" && !(await blocks()).some(({ subject }) => subject === "From another week"));
  list = () => ({ status: 502, body: { error: "teams" } });
  await reload();
  const failed = [await text(".calendar-notice-text"), (await blocks()).length];
  check("a failed refresh keeps the events and says so", failed[0] === "The calendar couldn't be loaded." && failed[1] === placed.length, failed);
  list = () => ({ status: 503, body: { error: "teams not signed in" } });
  await press(".calendar-notice-action", "Retry");
  check("without Teams it says that", (await text(".calendar-notice-text")) === "Teams is not signed in.");
  list = onTime;
  await press(".calendar-notice-action", "Retry");
  check("a load that works takes the line away", !(await seen(".calendar-notice")));
  mock.take();
  await page.ev(() => void timers.filter(({ ms }) => ms === 300000).at(-1).run());
  await quiet();
  const every = loads().length;
  await go("#/");
  await page.ev(() => void timers.filter(({ ms }) => ms === 300000).at(-1).run());
  mock.tell({ type: "calendar", data: {} });
  await wait(350);
  await quiet();
  const away = loads().length;
  await go("#/calendar");
  check("it loads every five minutes and at each opening, not while it is away", [every, away, loads().length].join() === "1,0,1", [every, away]);

  await view("Day");
  const runTicks = (hours) =>
    page.ev((by) => {
      window.ahead += by * 3600000;
      for (const { run, ms } of timers) if (ms === 30000) run();
    }, hours);
  await runTicks(2);
  const later = await page.ev(() => parseFloat(document.querySelector(".calendar-now.today").style.top));
  check("the now line moves", Math.abs(later - (12 + 20 / 60) * HOUR) < 6, later);
  await runTicks(13);
  await quiet();
  check("after midnight today is the next day", (await title()) === "December 24, 2026", await title());

  // The arithmetic, on the days the clock changes.
  for (const [now, from, to, hours] of [
    ["2026-03-25T12:00:00+01:00", "2026-03-23T00:00:00+01:00", "2026-03-30T00:00:00+02:00", 23],
    ["2026-10-21T12:00:00+02:00", "2026-10-19T00:00:00+02:00", "2026-10-26T00:00:00+01:00", 25],
  ]) {
    const [saturday, sunday] = hours === 23 ? ["2026-03-28", "2026-03-29"] : ["2026-10-24", "2026-10-25"];
    const [before, after] = [from.slice(-6), to.slice(-6)];
    events = [
      event("Before", `${saturday}T09:00:00${before}`, `${saturday}T10:00:00${before}`),
      event("After", `${sunday}T09:00:00${after}`, `${sunday}T10:00:00${after}`),
      // By the wall clock two hours in spring and one in autumn, whatever passed.
      event("Through", `${sunday}T01:30:00${before}`, `${sunday}T${hours === 23 ? "03:30" : "02:30"}:00${after}`),
    ];
    mock.take();
    await at(BERLIN, now);
    const range = loads().at(-1).line;
    const heads = await page.ev(() => [...document.querySelectorAll(".calendar-column")].map((node) => node.dataset.day));
    const found = await blocks();
    const top = (subject) => found.find((block) => block.subject === subject);
    check(
      `the week with the day of ${hours} hours`,
      new Set(heads).size === 7 && heads[6] === sunday && range === `GET /api/calendar?from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}`,
      [heads, range],
    );
    check(`09:00 is at the 09:00 line on both sides of it (${hours})`, near(top("Before").top, 9 * HOUR) && near(top("After").top, 9 * HOUR) && top("After").day === sunday, found);
    check(`an event through the change (${hours})`, near(top("Through").top, 1.5 * HOUR) && near(top("Through").height, (hours === 23 ? 2 : 1) * HOUR - 2), top("Through"));
  }
  const repeated = await layout("(m) => m.placeDays([{ start: '2026-10-25T00:30:00Z', end: '2026-10-25T01:15:00Z' }], [new Date(2026, 9, 25)])[0].blocks[0]");
  check("in the hour that repeats, the real length counts", repeated.from === 150 && repeated.to === 195, repeated);
  const sums = await layout(`(m) => {
    const day = (key) => m.readDay(key);
    const cut = m.placeDays([{ start: day("2026-12-24"), end: day("2026-12-24") }], [day("2026-12-23"), day("2026-12-24")]);
    return {
      titles: [m.titleOf("week", day("2026-12-31")), m.titleOf("week", day("2026-09-30")), m.titleOf("day", day("2026-12-03"))],
      steps: [m.shiftedDay("month", day("2027-01-31"), 1), m.shiftedDay("week", day("2026-12-28"), 1), m.shiftedDay("day", day("2026-03-01"), -1)].map(m.dayKey),
      skipped: [m.momentOf("2026-03-29", "02:30"), m.readDay("2026-02-30"), m.readDay("")],
      midnight: m.allDaySpan({ start: day("2026-12-24"), end: day("2026-12-26") }),
      empty: cut.map(({ blocks }) => blocks.length),
      bars: m.allDayBars([{ allDay: [0, 1] }, { allDay: [0] }, { allDay: [0, 2] }]),
    };
  }`);
  check("titles", sums.titles.join(";") === "December 28, 2026 - January 3, 2027;September 28 - October 4, 2026;December 3, 2026", sums.titles);
  check("steps", sums.steps.join() === "2027-02-28,2027-01-04,2026-02-28", sums.steps);
  check("days and times that do not exist", sums.skipped.every((value) => value === null), sums.skipped);
  check("midnight to midnight is all day, no length at midnight is on that day only", sums.midnight !== null && sums.empty.join() === "0,1", sums);
  check("bars take the first free line", sums.bars.map(({ index, first, last, lane }) => [index, first, last, lane].join("")).join() === "0020,1001,2221", sums.bars);

  // An all-day event is on its dates everywhere.
  for (const zone of ["America/Los_Angeles", "Asia/Tokyo"]) {
    events = [allDay("Holiday", "2026-12-24", "2026-12-25")];
    await at(zone, "2026-12-23T12:00:00Z");
    await view("Agenda");
    const holiday = await agenda();
    await view("Week");
    const column = await page.ev(() => {
      const left = document.querySelector(".calendar-all-day .calendar-bar").getBoundingClientRect().left;
      return [...document.querySelectorAll(".calendar-column")].findLast((node) => node.getBoundingClientRect().left <= left).dataset.day;
    });
    check(`an all-day event keeps its date in ${zone}`, holiday.length === 1 && holiday[0][0] === "Tomorrow" && column === "2026-12-24", [holiday, column]);
  }

  // Side by side.
  events = [december("One", 23, "10:00", "12:00"), december("Two", 23, "10:30", "11:30"), december("Three", 23, "11:00", "13:00"), december("Alone", 23, "13:00", "14:00")];
  await at(BERLIN, NOW);
  const beside = (await blocks()).sort((a, b) => a.left - b.left);
  const three = ["One", "Two", "Three"].map((name) => beside.find(({ subject }) => subject === name));
  const alone = beside.find(({ subject }) => subject === "Alone");
  check(
    "three at one time stand side by side",
    three[0].right <= three[1].left + 0.5 && three[1].right <= three[2].left + 0.5 && near(alone.right - alone.left, 3 * (three[0].right - three[0].left)),
    three,
  );

  // Joining, and what others wrote.
  const links = {
    "Teams one": JOIN,
    "Teams two": "https://teams.cloud.microsoft/meet/123",
    "Fake host": "https://teams.microsoft.com.evil.example/x",
    "Fake user": "https://teams.microsoft.com@evil.example/x",
    "Fake port": "https://teams.microsoft.com:8443/x",
    "No lock": "http://teams.microsoft.com/x",
    Script: "javascript:window.pwned=1",
    Nothing: null,
  };
  events = Object.entries(links).map(([subject, join_url], index) => december(subject, 23, `${10 + index}:00`, `${11 + index}:00`, { join_url }));
  events.push(december("Off", 23, "18:00", "19:00", { join_url: JOIN, cancelled: true }));
  await at(BERLIN, NOW, { "rt.calendar.view": "agenda" });
  const joins = await page.ev(() => [...document.querySelectorAll(".calendar-join")].map((node) => [node.parentNode.querySelector(".calendar-agenda-subject").textContent, node.href, node.target, node.rel].join(" ")));
  check("only a Teams address is joined", joins.join(";") === `Teams one ${JOIN} _blank noopener noreferrer;Teams two https://teams.cloud.microsoft/meet/123 _blank noopener noreferrer`, joins);
  const plain = {};
  for (const subject of [...Object.keys(links), "Off"]) {
    await press(".calendar-agenda-open", subject);
    plain[subject] = await page.ev(() => [...document.querySelectorAll(".calendar-facts a")].map((node) => node.textContent).join());
    await close();
  }
  check(
    "another web address is a link that names its host",
    Object.values(plain).join("|") === "Join|Join|teams.microsoft.com.evil.example|evil.example|teams.microsoft.com:8443|teams.microsoft.com|||",
    plain,
  );

  events = [december(HOSTILE, 23, "12:00", "13:00", { location: `${HOSTILE} https://example.com/room?a=1. javascript:window.pwned=1`, organizer: { name: HOSTILE, mail: null } })];
  details = {
    attendees: [
      { name: HOSTILE, mail: "x@example.com", response: "accepted", required: true },
      { name: "Alex Kim", mail: "alex.kim@example.com", response: "accepted", required: true },
      { name: "Alex Kim", mail: "akim2@example.com", response: "none", required: false },
      { name: "Priya Nair", mail: "priya@example.com", response: "none", required: true },
    ],
    body: [{ t: "text", v: `${HOSTILE} ${"wide".repeat(200)}` }, { t: "link", href: "javascript:window.pwned=1", c: [{ t: "text", v: "press" }] }],
    zone: "America/New_York",
  };
  await reload();
  await view("Day");
  await press(".calendar-block-open");
  const said = await page.ev(() => {
    const box = document.querySelector("dialog[open]");
    return {
      title: box.querySelector(".dialog-title").textContent,
      when: box.querySelector(".calendar-line-text").innerText,
      links: [...box.querySelectorAll("a")].map((node) => node.href).join(),
      groups: [...box.querySelectorAll(".calendar-group")].map((node) => node.innerText.split("\n").join("|")),
      pictures: box.querySelectorAll("img").length,
      body: box.querySelector(".calendar-body").textContent,
      wide: box.querySelector(".dialog-body").scrollWidth > box.querySelector(".dialog-body").clientWidth,
      pwned: window.pwned,
    };
  });
  check(
    "what others wrote stays text",
    said.title === HOSTILE && said.links === "https://example.com/room?a=1" && said.pictures === 0 && said.body.startsWith(HOSTILE) && said.pwned === undefined,
    said,
  );
  check("wide text does not scroll the dialog", !said.wide);
  check("the event's own zone, when it differs", said.when === "Wed, Dec 23, 2026 12:00 - 13:00\n06:00 - 07:00 in America/New_York", said.when);
  check(
    "people by their answer, the address when two share a name",
    said.groups.length === 2 && said.groups[0].startsWith("Accepted: 2") && said.groups[0].endsWith("AK|Alex Kim|alex.kim@example.com") && said.groups[1] === "Didn't respond: 2|AK|Alex Kim|akim2@example.com|Optional|PN|Priya Nair",
    said.groups,
  );
  await close();
  details = { zone: "Europe/Paris" };
  await press(".calendar-block-open");
  check("and not when the clocks agree", (await text(".calendar-line-text")) === "Wed, Dec 23, 2026 12:00 - 13:00");
  await close();
  const zones = await layout("(m) => ['Asia/Tokyo', 'Not/AZone', null].map((zone) => m.ownZoneLabel({ start: '2026-12-23T16:00:00Z', end: '2026-12-23T17:00:00Z' }, zone))");
  check("another date there is said, an unknown zone is not", zones.join("|") === "Thu, Dec 24, 2026 01:00 - 02:00 in Asia/Tokyo||", zones);
  details = {};

  // Answers.
  events = [review, standup];
  await at(BERLIN, NOW, { "rt.calendar.view": "day" });
  mock.take();
  const answerNow = async (label) => {
    await wait(ARMED_MS);
    await click(".calendar-reply:not([hidden])", label);
  };
  const states = () => page.ev(() => [...document.querySelectorAll(".calendar-reply")].map((node) => (node.hidden ? "-" : node.disabled ? "off" : "on")).join());
  await click(".calendar-block-open", "Design review");
  await click(".calendar-reply", "Accept");
  await quiet();
  const opened = lines();
  check("an answer button does nothing at once", opened.every(({ line }) => line.startsWith("GET ")));
  check(
    "the details are asked with the id in the query, slashes and all",
    opened.some(({ line }) => line === `GET /api/calendar/event?id=${encodeURIComponent(review.id)}&uid=${review.uid}`),
    opened.map(({ line }) => line),
  );
  const slow = hold();
  respond = () => slow.held;
  await answerNow("Accept");
  await click(".calendar-reply", "Accept");
  await click(".calendar-reply", "Decline");
  const during = await states();
  await close();
  await click(".calendar-block-open", "Design review");
  await quiet(1);
  const anew = await states();
  slow.release({ status: 201, body: { id: "x" } });
  await quiet();
  const [accepted, ...more] = writes();
  check(
    "one tap is one answer, with every button off while it runs, also in a dialog opened anew",
    during === "off,off,off" && anew === "off,off,off" && more.length === 0 && accepted.line === "POST /api/calendar/response",
    [during, anew, more],
  );
  const { id: firstId, ...rest } = accepted.body;
  check("what is sent", /^[0-9a-f]{32}$/.test(firstId) && JSON.stringify(rest) === JSON.stringify({ event: review.id, response: "accept", notify: true, uid: review.uid }), accepted.body);
  check("it is told, and shown before the calendar service has it", (await toast()) === "Accepted" && (await states()) === "off,on,on", [await toast(), await states()]);
  await close();
  await reload();
  await press(".calendar-block-open", "Design review");
  check("also over the list loaded since", (await states()) === "off,on,on");
  respond = () => ({ status: 201, body: { id: "x" } });
  await click(".calendar-answer input[type=checkbox]");
  await answerNow("Decline");
  await quiet();
  const declined = writes();
  check("without an email to the organizer", declined.length === 1 && declined[0].body.notify === false && declined[0].body.response === "decline", declined);
  check("a declined event leaves the day", (await toast()) === "Declined" && !(await blocks()).some(({ subject }) => subject === "Design review") && !(await isOpen()));

  await press(".calendar-block-open", "Standup");
  const occurrence = await states();
  await click(".calendar-scope label", "Entire series");
  const whole = await states();
  await answerNow("Decline");
  await quiet();
  const series = writes();
  check(
    "a whole series is accepted or declined, by its own id",
    occurrence === "off,on,on" && whole === "on,-,on" && series.length === 1 && series[0].line === "POST /api/calendar/response" && series[0].body.event === "m1" && series[0].body.uid === null,
    [occurrence, whole, series],
  );
  const interview = december("Interview", 23, "10:00", "11:00", { response: "none", series: true, master: "m2" });
  events = [interview];
  await reload();
  mock.take();
  await press(".calendar-block-open", "Interview");
  const detailsAsked = lines().filter(({ line }) => line.startsWith("GET /api/calendar/event")).map(({ line }) => line);
  check("an occurrence's details are asked without its uid", detailsAsked.join() === `GET /api/calendar/event?id=${interview.id}`, detailsAsked);
  const tries = [];
  for (const [name, answer, stays, message] of [
    ["not sent", { status: 502, body: { error: "not sent" } }, true, "Your response could not be sent."],
    ["not signed in", { status: 503, body: { error: "teams not signed in" } }, true, "Teams is not signed in."],
    ["no event", { status: 400, body: { error: "event" } }, true, "Your response could not be sent."],
    ["maybe sent", { status: 504, body: { error: "maybe sent" } }, false, "Your response may have been sent. The calendar is loaded again."],
    ["a proxy's error", { status: 502, body: { error: "bad gateway" } }, false, "Your response may have been sent. The calendar is loaded again."],
    ["no answer", { drop: true }, false, "Your response may have been sent. The calendar is loaded again."],
  ]) {
    respond = () => answer;
    await close();
    await press(".calendar-block-open", "Interview");
    mock.take();
    await answerNow("Tentative");
    await quiet();
    const all = lines();
    const sent = all.find(({ line }) => line.startsWith("POST")).body;
    tries.push(sent.id);
    if (tries.length === 1) check("one occurrence is answered without its uid, never by the series'", sent.event !== "m2" && sent.uid === null, sent);
    const told = stays ? await text(".calendar-problem") : await toast();
    const loaded = all.some(({ line }) => line.startsWith("GET /api/calendar?"));
    check(`an answer: ${name}`, tried(all) === 1 && (await isOpen()) === stays && told === message && (stays || loaded), [tried(all), told, loaded]);
  }
  check("each try has its own id", new Set(tries).size === 6, tries);
  await close();

  // New meeting.
  events = [];
  await at(BERLIN, NOW, { "rt.calendar.view": "day" });
  const BUTTON = "dialog[open] .dialog-button";
  const PERSON = "[role=combobox]";
  const TITLE = ".calendar-form input[type=text]";
  const field = (name) => `[aria-label='${name}']`;
  const set = (selector, value) =>
    page.ev(([to, typed]) => {
      const node = document.querySelector(to);
      node.value = typed;
      node.dispatchEvent(new Event("input", { bubbles: true }));
    }, [selector, value]);
  const values = () => page.ev(() => [...document.querySelectorAll(".calendar-when input")].map((node) => node.value).join());
  const problem = () => text("dialog[open] .dialog-problem");
  const key = async (name, code) => {
    for (const type of ["keyDown", "keyUp"]) await page.send("Input.dispatchKeyEvent", { type, key: name, code: name, windowsVirtualKeyCode: code, ...(name === "Enter" ? { text: "\r" } : {}) });
  };
  const newMeeting = async () => {
    await press(".calendar-button.primary");
    await wait(ARMED_MS);
  };
  const send = () => press(BUTTON);
  const chips = () => texts(".calendar-chip-text");
  mock.take();
  await click(".calendar-button.primary");
  await set(TITLE, "Too soon");
  await click(BUTTON);
  await quiet();
  check("the button does nothing at once", writes().length === 0 && (await isOpen()));
  check("the next half hour, for half an hour", (await values()) === "2026-12-23,10:30,2026-12-23,11:00", await values());
  await wait(ARMED_MS);
  await set(TITLE, " ");
  await send();
  const problems = [await problem()];
  await set(TITLE, "Planning");
  await set(field("Start date"), "");
  await send();
  problems.push(await problem());
  await set(field("Start date"), "2027-03-28");
  await set(field("Start time"), "02:30");
  const moved = await values();
  await send();
  problems.push(await problem());
  await set(field("Start time"), "01:30");
  await set(field("End time"), "02:15");
  await send();
  problems.push(await problem());
  await set(field("End time"), "01:30");
  await send();
  problems.push(await problem());
  check("the end moves along with the start", moved === "2027-03-28,02:30,2027-03-28,03:00", moved);
  check(
    "what is wrong is said, and nothing sent",
    problems.join("|") === "Add a title.|Pick a date.|That start time does not exist.|That end time does not exist.|The end must be after the start." && writes().length === 0,
    problems,
  );
  for (const selector of [TITLE, PERSON, field("Start date"), field("End time"), ".calendar-check input"]) {
    await page.ev((to) => document.querySelector(to).focus(), selector);
    await key("Enter", 13);
  }
  await quiet();
  check("Enter in a field sends nothing", writes().length === 0 && (await isOpen()));

  // People.
  const label = () => text(BUTTON);
  const labels = [await label()];
  await set(PERSON, "alex");
  await page.until(() => document.querySelectorAll(".calendar-people-row").length === 3);
  const found = await page.ev(() => [...document.querySelectorAll(".calendar-people-row")].map((node) => [node.querySelector(".calendar-person-name").textContent, node.querySelector(".calendar-person-more").textContent, node.disabled].join("|")));
  check(
    "people of one name are told apart, one without an address cannot be picked",
    found.join(";") === "Alex Kim|alex.kim@example.com · Designer|false;Alex Kim|akim2@example.com|false;Alexandra Room|No email address found|true",
    found,
  );
  await page.ev((to) => document.querySelector(to).focus(), PERSON);
  await key("Enter", 13);
  check("Enter picks nobody by itself", (await chips()).length === 0);
  await key("ArrowDown", 40);
  await key("ArrowDown", 40);
  await key("Enter", 13);
  check("only the row the arrows chose", (await chips()).join() === "Alex Kimakim2@example.com", await chips());
  labels.push(await label());
  await set(PERSON, "alex");
  await page.until(() => document.querySelectorAll(".calendar-people-row").length === 3);
  await click(".calendar-people-row", "Designer");
  await set(PERSON, "sam@example.com");
  await key("Enter", 13);
  labels.push(await label());
  check("the button says how many get an invitation", labels.join() === "Save,Send invite to 1 person,Send invite to 3 people", labels);
  await set(PERSON, "SAM@example.com; eva@example.com, bob");
  check("pasted addresses become chips, the same one once", (await chips()).length === 4 && (await page.ev((to) => document.querySelector(to).value, PERSON)) === "bob", await chips());
  await quiet();
  await set(field("End time"), "02:00");
  await set(field("Start date"), "2027-07-01");
  mock.take();
  await send();
  check("text left in the box holds the sending", (await problem()) === "Add or remove “bob” first." && writes().length === 0, await problem());
  await set(PERSON, "");
  await key("Backspace", 8);
  check("Backspace in the empty box takes the last one", (await chips()).at(-1) === "sam@example.com", await chips());
  const older = hold();
  search = ({ url }) => (url.searchParams.get("q") === "al" ? older.held : { body: { people: [PEOPLE[1]] } });
  await set(PERSON, "al");
  await wait(300);
  await set(PERSON, "alex");
  const early = (await texts(".calendar-people-row")).length;
  await page.until(() => document.querySelector(".calendar-people-row") !== null);
  older.release({ body: { people: [{ id: "p9", name: "Al Late", mail: "late@example.com", title: null }] } });
  await quiet();
  const kept = await texts(".calendar-people-row");
  check("a late answer of the search is dropped", early === 0 && kept.length === 1 && kept[0].includes("akim2@example.com"), [early, kept]);
  let partial = true;
  const partialAsked = [];
  search = ({ url }) => {
    partialAsked.push(url.searchParams.get("q"));
    const body = partial ? { people: [], partial: true } : { people: [PEOPLE[0]], partial: false };
    partial = false;
    return { body };
  };
  await set(PERSON, "kim");
  await wait(300);
  await quiet();
  const still = await text(".calendar-people-list");
  await wait(1300);
  await quiet();
  const afterwards = await texts(".calendar-people-row");
  check(
    "a partial answer says so and asks once more",
    still === "Still searching the directory…" && partialAsked.join() === "kim,kim" && afterwards.length === 1 && afterwards[0].includes("alex.kim@example.com"),
    [still, partialAsked, afterwards],
  );
  const says = [];
  for (const status of [404, 502]) {
    search = () => ({ status, body: { error: status === 404 ? "not found" : "teams" } });
    await set(PERSON, `nobody${status}`);
    await wait(300);
    await quiet();
    says.push(await text(".calendar-people-list"));
  }
  check("without a search an address can be typed", says.join("|") === "Search is not available. Type an email address.|Search failed. Type an email address.", says);
  await set(PERSON, "");

  // Sending.
  mock.take();
  const held = hold();
  create = () => held.held;
  await click(BUTTON);
  await quiet(1);
  await click(BUTTON);
  await click(".calendar-chip-remove");
  const locked = await page.ev(() => [document.querySelector(".calendar-form").disabled, document.querySelector(".dialog-actions button").disabled, document.querySelector(".dialog-actions button").textContent, document.querySelector(".calendar-chip-remove").matches(":disabled"), document.querySelectorAll(".calendar-chip").length].join());
  held.release({ status: 502, body: { error: "not sent" } });
  await quiet();
  const [created, ...again] = writes();
  check("while it is sent nothing can be changed or sent again", locked === "true,true,Sending…,true,3" && again.length === 0, [locked, again.length]);
  const { id: createId, ...payload } = created.body;
  check(
    "a summer date chosen in winter has the offset of summer",
    JSON.stringify(payload) ===
      JSON.stringify({
        title: "Planning", all_day: false, start: "2027-07-01T01:30:00+02:00", end: "2027-07-01T02:00:00+02:00",
        attendees: [{ name: "Alex Kim", mail: "akim2@example.com" }, { name: "Alex Kim", mail: "alex.kim@example.com" }, { name: "sam@example.com", mail: "sam@example.com" }],
        teams: true, note: "",
      }),
    payload,
  );
  check("not sent: the form stays as it was", (await problem()) === "Not sent. Try again." && (await label()) === "Send invite to 3 people" && !(await seen(".calendar-notice")), await problem());
  create = () => ({ status: 503, body: { error: "teams not signed in" } });
  await send();
  const signedOut = await problem();
  await set(".calendar-note", "With notes");
  await send();
  const retried = writes().map(({ body }) => body.id);
  check("after a clear \"not sent\" every tap has a new id, so a try again can work", signedOut === "Not sent: Teams is not signed in." && retried.length === 2 && new Set([createId, ...retried]).size === 3, [signedOut, retried]);
  create = () => ({ status: 201, body: { id: "new" } });
  await click(".calendar-check", "All day");
  await set(field("End date"), "2027-07-02");
  await click(".calendar-check", "Teams meeting");
  mock.take();
  await send();
  const whole2 = lines();
  const body = whole2.find(({ line }) => line === "POST /api/calendar")?.body;
  check("an all-day event ends on the day after its last", body?.all_day === true && body.start === "2027-07-01" && body.end === "2027-07-03" && body.teams === false && body.note === "With notes", body);
  check("created: closed, told and loaded again", !(await isOpen()) && (await toast()) === "Meeting created" && whole2.some(({ line }) => line.startsWith("GET /api/calendar?")) && !(await seen(".calendar-notice")));
  await wait(5000);
  await quiet();
  check("and once more a little later", loads().length === 1);

  // Without a clear answer.
  const MAYBE = "“Planning” may have been created. Check the calendar before you create it again.";
  for (const [name, answer] of [
    ["maybe sent", { status: 504, body: { error: "maybe sent" } }],
    ["a dropped connection", { drop: true }],
    ["a proxy's error", { status: 502, body: { error: "bad gateway" } }],
  ]) {
    create = () => answer;
    await newMeeting();
    await set(TITLE, "Planning");
    await set(PERSON, "sam@example.com,");
    mock.take();
    await send();
    const calls = lines();
    check(`${name} is told above the calendar`, !(await isOpen()) && (await texts(".calendar-notice-text")).join() === MAYBE && tried(calls) === 1 && calls.some(({ line }) => line.startsWith("GET /api/calendar?")), [await texts(".calendar-notice-text"), tried(calls)]);
    await start();
    await go("#/calendar");
    const stays = await texts(".calendar-notice-text");
    await press(".calendar-notice-action", "Dismiss");
    check("it outlives a reload of the page until it is dismissed, and nothing is sent again", stays.join() === MAYBE && !(await seen(".calendar-notice")) && writes().length === 0, stays);
  }
  await newMeeting();
  await set(TITLE, "Planning");
  await set(PERSON, "sam@example.com,");
  mock.take();
  await send();
  const lost = writes()[0].body;
  create = () => ({ status: 201, body: { id: "new" } });
  await click(".calendar-notice-action", "Put the details back");
  await click(BUTTON);
  await quiet();
  const back = [writes().length, await text(".calendar-form-warning"), (await chips()).join(), await page.ev((to) => document.querySelector(to).value, TITLE)];
  check("the details come back into the form, which warns and waits", back.join("|") === `0|${MAYBE}|sam@example.com|Planning`, back);
  await wait(ARMED_MS);
  await send();
  const second = writes();
  check("the new try has a new id and ends the notice", second.length === 1 && second[0].body.id !== lost.id && second[0].body.start === lost.start && !(await seen(".calendar-notice")), second);

  // The dialog is closed while it is sent.
  const closing = async (answer) => {
    const running = hold();
    create = () => running.held;
    await newMeeting();
    await set(TITLE, "Planning");
    await click(BUTTON);
    await quiet(1);
    await close();
    await click(".calendar-button.primary");
    const refused = [await isOpen(), await toast()].join();
    const early = await seen(".calendar-notice");
    running.release(answer);
    await quiet();
    return { refused, early, toast: await toast(), notice: (await texts(".calendar-notice-text")).join() };
  };
  const done = await closing({ status: 201, body: { id: "new" } });
  check("only one at a time", done.refused === "false,“Planning” is still being created." && !done.early, done);
  check("closed meanwhile, it is still told", done.toast === "Meeting created" && done.notice === "", done);
  const never = await closing({ status: 502, body: { error: "not sent" } });
  check("also that it was not created", never.notice === "“Planning” was not created.", never);
  await press(".calendar-notice-action", "Dismiss");
  const unclear = await closing({ status: 504, body: { error: "maybe sent" } });
  check("or may have been", unclear.notice === MAYBE, unclear);

  // A login page in front of the server: the page loads again by itself, without the form.
  await press(".calendar-notice-action", "Dismiss");
  await newMeeting();
  await set(TITLE, "Planning");
  mock.proxy = { status: 401, body: "log in" };
  await click(BUTTON);
  await page.until(() => document.querySelector(".load-problem") !== null);
  mock.proxy = null;
  await start();
  await go("#/calendar");
  check("a lost login keeps the details", (await text(".calendar-notice-text")) === "“Planning” was not created.", await text(".calendar-notice-text"));
  await press(".calendar-notice-action", "Dismiss");
  create = () => ({ status: 504, body: { error: "maybe sent" } });
  await newMeeting();
  await set(TITLE, "Planning");
  await send();

  // Signing out and in makes a new view.
  mock.session = "two";
  mock.tell({ type: "calendar", data: {} });
  await page.until(() => document.querySelector(".token-form") !== null);
  await page.ev(() => {
    document.querySelector(".token-form input").value = "token";
    document.querySelector(".token-form button").click();
  });
  await page.until(() => document.querySelector(".calendar-view") !== null);
  await quiet();
  check("a new sign-in keeps the notice and the view", (await text(".calendar-notice-text")) === MAYBE && (await title()) === "December 23, 2026");
  await press(".calendar-notice-action", "Dismiss");
  await newMeeting();
  await set(TITLE, "Planning");
  mock.session = "three";
  await send();
  check("a lost session closes the form", (await seen(".token-form")) && !(await isOpen()));
  mock.session = "two";
  await start();
  await go("#/calendar");
  check("and its details are kept", (await text(".calendar-notice-text")) === "“Planning” was not created.", await text(".calendar-notice-text"));
  await press(".calendar-notice-action", "Dismiss");

  // A double click on an empty slot.
  await page.ev((hour) => {
    const column = document.querySelector(".calendar-column");
    const box = column.getBoundingClientRect();
    const at = { bubbles: true, clientX: box.left + 50, clientY: box.top + 13.6 * hour };
    column.dispatchEvent(new MouseEvent("click", at));
    window.single = document.querySelector("dialog[open]") !== null;
    column.dispatchEvent(new MouseEvent("dblclick", at));
  }, HOUR);
  check("a double click takes that half hour", (await values()) === "2026-12-23,13:30,2026-12-23,14:00" && !(await page.ev(() => window.single)), await values());
  await close();

  // A phone.
  const long = "A meeting with a very long name ".repeat(6) + "x".repeat(120);
  events = [
    december(long, 23, "11:00", "12:00", { join_url: JOIN, response: "none", location: `https://example.com/${"path".repeat(40)}`, series: true, master: "m9" }),
    december(long, 23, "11:00", "12:00", { join_url: JOIN }),
    allDay(long, "2026-12-22", "2026-12-28"),
  ];
  details = { attendees: [{ name: "n".repeat(200), mail: `${"m".repeat(100)}@example.com`, response: "accepted", required: true }], body: [{ t: "table", rows: [Array(12).fill([{ t: "text", v: "cell cell" }])] }] };
  search = () => ({ body: { people: [{ id: "p1", name: "n".repeat(200), mail: `${"m".repeat(100)}@example.com`, title: "t".repeat(100) }] } });
  await page.size(390, 844, true);
  mock.take();
  await at(BERLIN, "2026-12-30T10:20:00+01:00");
  check("a phone opens the agenda, with the tab bar", (await title()) === "December 30, 2026 - January 5, 2027" && (await seen(".tab-bar")) && (await seen(".calendar-agenda")), await title());
  // The width of the page, and of what does not scroll by itself.
  const wide = () =>
    page.ev(() => {
      const root = document.querySelector("dialog[open]") || document.querySelector(".calendar-view");
      const out = [...root.querySelectorAll("*")].filter((node) => {
        if (node.closest(".calendar-body") && !node.matches(".calendar-body")) return false;
        const box = node.getBoundingClientRect();
        const cut = node.parentElement.closest(".calendar-block-fill, .calendar-bar, .calendar-agenda-text, .calendar-chip-text, .calendar-person-text");
        return box.width > 0 && !cut && (box.right > innerWidth + 0.5 || box.left < -0.5);
      });
      const sideways = [...root.querySelectorAll(".dialog-body, .calendar-content > *")].filter((node) => node.scrollWidth > node.clientWidth);
      return [document.documentElement.scrollWidth > innerWidth, ...out, ...sideways].filter(Boolean).map((node) => node.className || String(node));
    });
  const small = (selector) =>
    page.ev((to) => [...document.querySelectorAll(to)].filter((node) => node.getClientRects().length > 0 && node.getBoundingClientRect().height < 44).map((node) => node.className), selector);
  for (const name of ["Agenda", "Day", "Week", "Month"]) {
    await view(name);
    const far = await wide();
    await press(".calendar-button.square");
    if (name === "Day") for (let day = 0; day < 6; day++) await click(".calendar-button.square");
    await quiet();
    const near = [...(await wide()), ...(await small(".calendar-header button, .calendar-agenda-open, .calendar-agenda .calendar-join"))];
    check(`${name} fits a phone`, far.length === 0 && near.length === 0, [far, near]);
    if (name === "Month") await press(".calendar-month-day");
    await press(".calendar-button.outline");
  }
  await view("Day");
  for (let day = 0; day < 7; day++) await click(".calendar-button.square");
  await quiet();
  await press(".calendar-block-open");
  const dialogs = [...(await wide()), ...(await small(".calendar-details button, .calendar-details label, .calendar-details-join"))];
  check("the details fit a phone", (await isOpen()) && dialogs.length === 0, dialogs);
  await close();
  await newMeeting();
  await set(PERSON, "nnn");
  await page.until(() => document.querySelector(".calendar-people-row") !== null);
  const rows = [...(await wide()), ...(await small(".calendar-people-row, .calendar-form input:not([type=checkbox]), .calendar-check"))];
  await click(".calendar-people-row");
  const form = [...rows, ...(await wide()), ...(await small(".calendar-chip-remove, .dialog-actions button"))];
  const zoom = await page.ev(() => [...document.querySelectorAll(".calendar-input")].filter((node) => parseFloat(getComputedStyle(node).fontSize) < 16).length);
  check("the new meeting fits a phone, and does not zoom", (await isOpen()) && form.length === 0 && zoom === 0, [form, zoom]);
  await close();
  await quiet();
  check("and nothing was sent from it", writes().length === 0);

  // A closed new meeting searches no more: not the second ask after a partial answer, not after a late one.
  const peopleAsks = () => lines().filter(({ line }) => line.startsWith("GET /api/people")).length;
  await newMeeting();
  search = () => ({ body: { people: [], partial: true } });
  await set(PERSON, "pat");
  await page.until(() => document.querySelector(".calendar-people-list")?.textContent === "Still searching the directory…");
  await close();
  mock.take();
  await wait(1300);
  await quiet();
  const afterPartial = peopleAsks();
  const lateSearch = hold();
  search = () => lateSearch.held;
  await newMeeting();
  mock.take();
  await set(PERSON, "quinn");
  let lateAsks = 0;
  for (let i = 0; i < 100 && lateAsks === 0; i++) {
    await wait(50);
    lateAsks += peopleAsks();
  }
  await close();
  lateSearch.release({ body: { people: [], partial: true } });
  await wait(1300);
  await quiet();
  lateAsks += peopleAsks();
  check("a closed new meeting searches no more", afterPartial === 0 && lateAsks === 1, [afterPartial, lateAsks]);
}
