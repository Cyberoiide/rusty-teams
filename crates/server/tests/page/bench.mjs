// Times the core loop of the page: first load, opening and switching chats, sending, scrolling a
// long chat. Prints medians, on a desktop and on a throttled phone.
//   node bench.mjs            the mock server, with chats sized like a real account
//   node bench.mjs <url>      a running `teams-server --demo` (web token "demo") for the loads
// Invented data only. Never point it at a real account: opening a chat marks it read.
import { launch, sleep } from "./browser.mjs";
import { chat, message, startMock } from "./mock.mjs";

// What a phone on a mobile network gets (Chrome's "Slow 4G"), and a desktop on Wi-Fi.
const PROFILES = {
  desktop: { cpu: 1, latency: 40, down: 20e6, up: 10e6, width: 1440, height: 900, phone: false },
  phone: { cpu: 4, latency: 150, down: 1.6e6, up: 0.75e6, width: 390, height: 844, phone: true },
};
// What Teams takes to answer a send and a read, on the mock.
const TEAMS_SEND_MS = 700;
const TEAMS_READ_MS = 600;
const QUIET_MS = 1000;
const OPENS = 6;
const SENDS = 5;

const median = (values) => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];
const kb = (bytes) => Math.round(bytes / 1024);

// Runs in the page before its scripts: long tasks, and room for every resource entry.
const PROBE = `
  performance.setResourceTimingBufferSize(10000);
  window.__long = [];
  new PerformanceObserver((list) => window.__long.push(...list.getEntries().map((e) => [e.startTime, e.duration])))
    .observe({ type: "longtask", buffered: true });
  addEventListener("pointerdown", () => (window.__t0 = performance.now()), true);
`;

async function openPage(browser, profile) {
  const page = await browser.page();
  await page.send("Network.enable");
  await page.send("Performance.enable");
  await page.send("Page.addScriptToEvaluateOnNewDocument", { source: PROBE });
  await page.size(profile.width, profile.height, profile.phone);
  if (profile.phone) await page.send("Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: 5 });
  await page.send("Emulation.setCPUThrottlingRate", { rate: profile.cpu });
  await page.send("Network.emulateNetworkConditions", {
    offline: false,
    latency: profile.latency,
    downloadThroughput: profile.down / 8,
    uploadThroughput: profile.up / 8,
  });
  return page;
}

async function metrics(page) {
  const { metrics: list } = await page.send("Performance.getMetrics");
  return Object.fromEntries(list.map(({ name, value }) => [name, value]));
}

// Requests, bytes over the wire, 404s and long tasks since `since` (page time), once nothing new
// has been asked for a while.
async function settle(page, since) {
  let count = -1;
  for (const end = Date.now() + 20000; Date.now() < end; ) {
    const now = await page.ev((from) => performance.getEntriesByType("resource").filter((e) => e.startTime >= from).length, since);
    if (now === count) break;
    count = now;
    await sleep(QUIET_MS);
  }
  return page.ev((from) => {
    const entries = performance.getEntriesByType("resource").filter((e) => e.startTime >= from);
    const nav = from === 0 ? performance.getEntriesByType("navigation") : [];
    const long = window.__long.filter(([start]) => start >= from);
    return {
      requests: entries.length + nav.length,
      bytes: [...entries, ...nav].reduce((sum, e) => sum + e.transferSize, 0),
      missing: entries.filter((e) => e.responseStatus === 404).length,
      longTasks: long.length,
      longMs: Math.round(long.reduce((sum, [, ms]) => sum + ms, 0)),
    };
  }, since);
}

// Signed in, loaded, list on the screen: ms from navigation to the first painted chat row.
async function load(page, url, cookie) {
  await page.send("Network.setCookie", { name: "rt_session", value: cookie, url });
  await page.send("Page.navigate", { url });
  // Polled in the page: a slow phone takes longer than `page.until` waits.
  const ms = await page.ev(async () => {
    while (!document.querySelector(".chat-row")) await new Promise((resolve) => setTimeout(resolve, 20));
    await new Promise(requestAnimationFrame);
    return performance.now();
  }).catch(async () => {
    await page.until(() => document.querySelector(".chat-row"));
    return page.ev(async () => {
      while (!document.querySelector(".chat-row")) await new Promise((resolve) => setTimeout(resolve, 20));
      return performance.now();
    });
  });
  return { ms: Math.round(ms), ...(await settle(page, 0)) };
}

// Presses the row of `id` as a finger or a mouse does, and gives the ms from the press to the
// first painted bubble of that chat.
async function open(page, profile, id) {
  if (profile.phone && (await page.ev(() => location.hash !== "#/"))) {
    await page.ev(() => void (location.hash = "#/"));
    await page.until(() => !document.querySelector(".shell.chat-open"));
  }
  const at = await page.ev((chatId) => {
    const row = [...document.querySelectorAll(".chat-row")].find((node) => node.getAttribute("href").endsWith(encodeURIComponent(chatId)));
    row.scrollIntoView({ block: "center" });
    const old = new Set(document.querySelectorAll(".bubble"));
    window.__shown = new Promise((resolve) => {
      const seen = () => [...document.querySelectorAll(".runway .bubble")].some((node) => !old.has(node));
      const observer = new MutationObserver(async () => {
        if (!seen()) return;
        observer.disconnect();
        await new Promise(requestAnimationFrame);
        await new Promise(requestAnimationFrame);
        resolve(performance.now() - window.__t0);
      });
      observer.observe(document.querySelector(".runway"), { childList: true, subtree: true });
    });
    const box = row.getBoundingClientRect();
    return { x: box.left + box.width / 2, y: box.top + box.height / 2 };
  }, id);
  const before = await metrics(page);
  if (profile.phone) {
    await page.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [at] });
    await sleep(80);
    await page.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  } else {
    await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", ...at });
    await sleep(150);
    await page.send("Input.dispatchMouseEvent", { type: "mousePressed", button: "left", clickCount: 1, ...at });
    await sleep(80);
    await page.send("Input.dispatchMouseEvent", { type: "mouseReleased", button: "left", clickCount: 1, ...at });
  }
  const t0 = await page.ev(() => window.__t0);
  const ms = await Promise.race([page.ev(() => window.__shown), sleep(20000).then(() => NaN)]);
  const spent = await settle(page, t0);
  const after = await metrics(page);
  return {
    ms: Math.round(ms),
    ...spent,
    layouts: after.LayoutCount - before.LayoutCount,
    layoutMs: Math.round((after.LayoutDuration - before.LayoutDuration) * 1000),
    scriptMs: Math.round((after.ScriptDuration - before.ScriptDuration) * 1000),
  };
}

// Types a line and sends it: ms from the press of Send to its bubble on the screen.
async function send(page, text) {
  return page.ev(async (line) => {
    const input = document.querySelector(".composer-input");
    input.value = line;
    input.dispatchEvent(new Event("input", { bubbles: true }));
    const start = performance.now();
    const shown = new Promise((resolve) => {
      const observer = new MutationObserver(() => {
        if (![...document.querySelectorAll(".runway .bubble")].some((node) => node.textContent.includes(line))) return;
        observer.disconnect();
        requestAnimationFrame(() => resolve(performance.now() - start));
      });
      observer.observe(document.querySelector(".runway"), { childList: true, subtree: true, characterData: true });
    });
    document.querySelector(".composer-send").click();
    return Math.round(await Promise.race([shown, new Promise((resolve) => setTimeout(() => resolve(NaN), 10000))]));
  }, text);
}

// Scrolls up the open chat for 4 s, as a fling does: frame times while older pages come in.
async function scroll(page) {
  return page.ev(async () => {
    const timeline = document.querySelector(".timeline");
    const frames = [];
    let last = performance.now();
    for (const end = last + 4000; performance.now() < end; ) {
      timeline.scrollTop -= 60;
      await new Promise(requestAnimationFrame);
      const now = performance.now();
      frames.push(now - last);
      last = now;
    }
    frames.sort((a, b) => a - b);
    return {
      frames: frames.length,
      p95: Math.round(frames[Math.floor(frames.length * 0.95)]),
      max: Math.round(frames.at(-1)),
      janky: frames.filter((ms) => ms > 50).length,
      bubbles: document.querySelectorAll(".bubble").length,
    };
  });
}

function report(name, runs) {
  const keys = Object.keys(runs[0]);
  const line = keys.map((key) => {
    const value = median(runs.map((run) => run[key]));
    return key === "bytes" ? `KB=${kb(value)}` : `${key}=${value}`;
  });
  console.log(`  ${name.padEnd(14)} ${line.join(" ")}  (median of ${runs.length})`);
  if (process.env.BENCH_ALL) console.log(runs.map((run) => JSON.stringify(run)).join("\n"));
}

// A real account's sizes: 200 chats, messages of a few hundred bytes to a few KB, one long chat.
function realLike(mock) {
  const words = "lorem ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod tempor ".repeat(6);
  for (let n = 0; n < 200; n++) {
    const made = chat(`r${n}`, `Person ${n}`, (i) => [{ t: "text", v: `${i} ${words.slice(0, 80 + ((i * 37) % 400))}` }]);
    made.messages = made.messages.map((entry, i) =>
      i % 4 ? entry : { ...entry, reactions: [{ emoji: "like", label: null, count: 2, mine: false, supported: true }] },
    );
    mock.chats[`r${n}`] = made;
  }
  const long = chat("long", "Long chat");
  long.messages = Array.from({ length: 3000 }, (_, i) => message(i, { spans: [{ t: "text", v: `${i} ${words.slice(0, 60 + ((i * 53) % 300))}` }] }));
  mock.chats.long = long;
  const wait = (ms) => () => sleep(ms).then(() => undefined);
  mock.route("POST", /^\/api\/chats\/([^/]+)\/messages$/, wait(TEAMS_SEND_MS));
  mock.route("POST", /^\/api\/chats\/([^/]+)\/sync$/, wait(TEAMS_READ_MS));
}

async function signIn(url) {
  const answer = await fetch(`${url}/api/session`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ token: "demo" }),
  });
  const found = /rt_session=([^;]+)/.exec(answer.headers.get("set-cookie") || "");
  if (!found) throw new Error(`sign-in: ${answer.status}`);
  return found[1];
}

const target = process.argv[2];
const browser = await launch();
try {
  for (const [name, profile] of Object.entries(PROFILES)) {
    if (process.env.BENCH_ONLY && process.env.BENCH_ONLY !== name) continue;
    console.log(`\n${name}`);
    if (target) {
      const cookie = await signIn(target);
      const page = await openPage(browser, profile);
      const cold = await load(page, target, cookie);
      const warm = [];
      for (let run = 0; run < 3; run++) warm.push(await load(page, target, cookie));
      report("load cold", [cold]);
      report("load warm", warm);
      const ids = await page.ev(() => [...document.querySelectorAll(".chat-row")].map((row) => decodeURIComponent(row.getAttribute("href").split("/").pop())));
      const opens = [];
      for (const id of ids.slice(0, OPENS)) opens.push(await open(page, profile, id));
      report("demo open", opens.filter((run) => !Number.isNaN(run.ms)));
      await page.close();
      continue;
    }
    const mock = await startMock();
    realLike(mock);
    const page = await openPage(browser, profile);
    await load(page, mock.url, mock.session);
    const ids = Array.from({ length: OPENS }, (_, n) => `r${n}`);
    const first = [];
    for (const id of ids) first.push(await open(page, profile, id));
    report("open first", first);
    const again = [];
    for (const id of ids) again.push(await open(page, profile, id));
    report("open again", again);
    const sends = [];
    for (let n = 0; n < SENDS; n++) sends.push({ ms: await send(page, `bench line ${n} ${Date.now()}`) });
    report("send", sends);
    await open(page, profile, "long");
    report("scroll long", [await scroll(page)]);
    await page.close();
    await mock.close();
  }
} finally {
  await browser.close();
}
