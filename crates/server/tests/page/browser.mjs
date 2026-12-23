// A headless Chromium over its DevTools protocol: $CHROMIUM, else `chromium` on the PATH.
import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

const WEBSOCKET_FLAG = "--experimental-websocket";
const CALL_MS = 30000;
const UNTIL_MS = 15000;

// Node 20 and 21 have WebSocket behind a flag: run the same script again with it.
if (typeof WebSocket === "undefined" && !process.execArgv.includes(WEBSOCKET_FLAG)) {
  const again = spawnSync(process.execPath, [WEBSOCKET_FLAG, ...process.argv.slice(1)], { stdio: "inherit" });
  process.exit(again.status ?? 1);
}

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function connect(url, onEvent = () => {}) {
  const socket = new WebSocket(url);
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve);
    socket.addEventListener("error", () => reject(new Error("cannot connect to Chromium")));
  });
  const waiting = new Map();
  let last = 0;
  socket.addEventListener("message", (event) => {
    const message = JSON.parse(event.data);
    if (!message.id) return onEvent(message);
    waiting.get(message.id)?.(message);
    waiting.delete(message.id);
  });
  return {
    close: () => socket.close(),
    send: (method, params = {}) =>
      new Promise((resolve, reject) => {
        const id = ++last;
        const timer = setTimeout(() => reject(new Error(`${method}: no answer`)), CALL_MS);
        waiting.set(id, ({ result, error }) => {
          clearTimeout(timer);
          if (error) reject(new Error(`${method}: ${error.message}`));
          else resolve(result);
        });
        socket.send(JSON.stringify({ id, method, params }));
      }),
  };
}

export async function launch() {
  const profile = mkdtempSync(join(tmpdir(), "rusty-teams-page-"));
  const chromium = spawn(
    process.env.CHROMIUM || "chromium",
    ["--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "--hide-scrollbars", "about:blank"],
    { stdio: ["ignore", "ignore", "pipe"] },
  );
  const gone = new Promise((resolve) => chromium.once("close", resolve));
  async function stop() {
    chromium.kill();
    await gone;
    rmSync(profile, { recursive: true, force: true, maxRetries: 5 });
  }
  const starting = new Promise((resolve, reject) => {
    chromium.once("error", (error) => reject(new Error(`cannot start Chromium, set $CHROMIUM: ${error.message}`)));
    chromium.once("exit", (code) => reject(new Error(`Chromium stopped with ${code}`)));
    createInterface(chromium.stderr).on("line", (line) => {
      const found = /DevTools listening on (ws:\S+)/.exec(line);
      if (found) resolve(found[1]);
    });
  });
  const endpoint = await starting.catch(async (error) => {
    await stop();
    throw error;
  });
  const browser = await connect(endpoint);

  return {
    // A page with its own cookies and storage. `problem` is told of script errors and refusals by
    // the content security policy.
    async page(problem = () => {}) {
      const { browserContextId } = await browser.send("Target.createBrowserContext");
      const { targetId } = await browser.send("Target.createTarget", { url: "about:blank", browserContextId });
      const { send, close } = await connect(`ws://${new URL(endpoint).host}/devtools/page/${targetId}`, (event) => {
        if (event.method === "Runtime.exceptionThrown") {
          const { text, exception } = event.params.exceptionDetails;
          problem(exception?.description || text);
        }
        const entry = event.method === "Log.entryAdded" && event.params.entry;
        if (entry && entry.source === "security" && entry.level === "error") problem(entry.text);
      });
      for (const domain of ["Runtime", "Log", "Page"]) await send(`${domain}.enable`);

      // Runs a function (with JSON arguments) or an expression in the page.
      async function ev(code, ...values) {
        const call = `(${code})(${values.map((value) => JSON.stringify(value)).join(", ")})`;
        const expression = typeof code === "function" ? call : code;
        const answer = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
        if (answer.exceptionDetails) throw new Error(answer.exceptionDetails.exception?.description || expression);
        return answer.result.value;
      }

      return {
        send,
        ev,
        size: (width, height, phone = false) =>
          send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: phone ? 3 : 1, mobile: phone }),
        // True once `code` gives something truthy, false if it never does. A page that loads again
        // drops the call, so that is a no for now.
        async until(code, ...values) {
          for (const end = Date.now() + UNTIL_MS; Date.now() < end; await sleep(50)) {
            if (await ev(code, ...values).catch(() => false)) return true;
          }
          return false;
        },
        async close() {
          close();
          await browser.send("Target.disposeBrowserContext", { browserContextId });
        },
      };
    },
    async close() {
      browser.close();
      await stop();
    },
  };
}
