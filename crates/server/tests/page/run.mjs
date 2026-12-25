// Runs every file in checks/ against the real page over a mock server: see README.md.
import { readdirSync } from "node:fs";
import { join } from "node:path";
import { launch, sleep } from "./browser.mjs";
import { startMock } from "./mock.mjs";

// The mock dates messages up to 200 minutes back, and checks want them on today's date: run Node and
// Chromium at about noon, local time, whatever the hour. Etc/GMT names have the sign the other way.
const toNoon = 12 - new Date().getUTCHours();
process.env.TZ = `Etc/GMT${toNoon > 0 ? "-" : "+"}${Math.abs(toNoon)}`;

// Longer than the 300 ms the page collects changes for.
const QUIET_MS = 500;
const folder = join(import.meta.dirname, "checks");
const names = readdirSync(folder).filter((name) => name.endsWith(".mjs")).sort();
const files = await Promise.all(names.map(async (name) => ({ name, ...(await import(join(folder, name))) })));
let failures = 0;

function check(name, passed, detail) {
  if (!passed) failures += 1;
  const said = passed || detail === undefined ? "" : ` ${JSON.stringify(detail)}`;
  console.log(`${passed ? "PASS" : "FAIL"} ${name}${said}`);
}

// For a route that answers with `held`, once `release` is called with the answer.
function hold() {
  let release;
  const held = new Promise((resolve) => (release = resolve));
  return { held, release };
}

// What most checks do with the page.
function helpers(mock, page) {
  // Waits until the page has nothing more to ask, but for `held` calls that a check holds back.
  // The wait runs in the page, so a slow machine slows it down too.
  async function quiet(held = 0) {
    const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
    let before;
    do {
      before = mock.traffic().events;
      // A page that loads again drops the wait.
      await page.ev(wait, QUIET_MS).catch(() => sleep(QUIET_MS));
    } while (mock.traffic().open > held || mock.traffic().events !== before);
  }
  const show = async (hash, held) => {
    await page.ev((to) => void (location.hash = to), hash);
    await quiet(held);
  };
  return {
    quiet,
    hold,
    // Loads the page, signed in, with the chat list on the screen.
    async start() {
      await page.send("Network.setCookie", { name: "rt_session", value: mock.session, url: mock.url });
      await page.send("Page.navigate", { url: mock.url });
      await page.until(() => document.querySelector(".chat-row") !== null);
      await quiet();
    },
    openChat: (id, held) => show(`#/chat/${encodeURIComponent(id)}`, held),
    closeChat: () => show("#/"),
    bubbles: () => page.ev(() => document.querySelectorAll(".bubble").length),
    lastText: () => page.ev(() => [...document.querySelectorAll(".body")].at(-1).textContent),
    atBottom: () =>
      page.ev(() => {
        const timeline = document.querySelector(".timeline");
        return timeline.scrollHeight - timeline.scrollTop - timeline.clientHeight < 8;
      }),
    // Scrolls, and waits until the page has noticed.
    scrollTo: (top) =>
      page.ev(async (to) => {
        document.querySelector(".timeline").scrollTop = to;
        for (let frame = 0; frame < 2; frame++) await new Promise(requestAnimationFrame);
      }, top),
    // How often `line` is among `calls`.
    count: (calls, line) => calls.filter((call) => call.line === line).length,
  };
}

const browser = await launch();
for (const { name, default: run } of files) {
  console.log(`\n${name}`);
  const mock = await startMock();
  for (const file of files) file.routes?.(mock);
  const page = await browser.page((problem) => check("no error in the page", false, problem));
  try {
    await page.size(1440, 900);
    await run({ mock, page, check, ...helpers(mock, page) });
  } catch (error) {
    check("ran to the end", false, error.message);
  }
  await page.close();
  await mock.close();
}
await browser.close();
console.log(failures ? `\n${failures} FAILED` : "\nALL PASS");
process.exitCode = failures ? 1 : 0;
