// Screenshots of a server started with --demo: see README.md.
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { launch, sleep } from "./browser.mjs";

const [server, folder = "."] = process.argv.slice(2);
const CHAT = "#/chat/19%3Ademo-release%40thread.v2";
const SHOTS = [
  ["phone-list.png", 390, 844, "#/"],
  ["phone-chat.png", 390, 844, CHAT],
  ["desktop.png", 1440, 900, CHAT],
];

const browser = await launch();
for (const [name, width, height, hash] of SHOTS) {
  const page = await browser.page();
  const phone = width < 700;
  await page.size(width, height, phone);
  await page.send("Emulation.setTouchEmulationEnabled", { enabled: phone });
  await page.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "dark" }] });
  await page.send("Page.navigate", { url: new URL("/", server).href });
  await page.until(() => document.querySelector("form.token-form") !== null);
  await page.ev((to) => {
    location.hash = to;
    document.querySelector("form.token-form input").value = "demo";
    document.querySelector("form.token-form button").click();
  }, hash);
  await page.until(() => document.querySelector(".chat-row") !== null);
  await sleep(1000);
  const { data } = await page.send("Page.captureScreenshot", { format: "png" });
  writeFileSync(join(folder, name), Buffer.from(data, "base64"));
  console.log(join(folder, name));
  await page.close();
}
await browser.close();
