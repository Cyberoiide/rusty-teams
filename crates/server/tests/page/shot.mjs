// Screenshots of a server started with --demo: see README.md. After the folder, addresses such as
// "#/calendar" are each taken on a phone and on a desktop instead of the usual three.
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { launch, sleep } from "./browser.mjs";

const [server, folder = ".", ...hashes] = process.argv.slice(2);
const CHAT = "#/chat/19%3Ademo-release%40thread.v2";
const USUAL = [
  ["phone-list.png", 390, 844, "#/"],
  ["phone-chat.png", 390, 844, CHAT],
  ["desktop.png", 1440, 900, CHAT],
];
const nameOf = (hash) => decodeURIComponent(hash).replace(/[^a-z0-9]+/gi, "-").replace(/^-|-$/g, "") || "list";
const SHOTS = hashes.length === 0 ? USUAL : hashes.flatMap((hash) => [
  [`${nameOf(hash)}-phone.png`, 390, 844, hash],
  [`${nameOf(hash)}-desktop.png`, 1440, 900, hash],
]);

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
  // A view without the chat list has it too, hidden.
  await page.until(() => document.querySelector(".chat-row") !== null);
  await sleep(1000);
  const { data } = await page.send("Page.captureScreenshot", { format: "png" });
  writeFileSync(join(folder, name), Buffer.from(data, "base64"));
  console.log(join(folder, name));
  await page.close();
}
await browser.close();
