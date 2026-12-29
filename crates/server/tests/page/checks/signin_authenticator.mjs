// The script that takes Microsoft's sign-in to the Authenticator app and reads its number
// (src/signin/authenticator.js), on a stand-in of Microsoft's page.
import { readFileSync } from "node:fs";
import { join } from "node:path";

const SCRIPT = readFileSync(join(import.meta.dirname, "../../../src/signin/authenticator.js"), "utf8");

export default async function ({ mock, page, check, start }) {
  await start();
  const run = async (mayAsk = true, origin = new URL(mock.url).origin) =>
    (await page.send("Runtime.evaluate", { expression: `${SCRIPT}(${JSON.stringify(origin)}, ${mayAsk})`, returnByValue: true })).result.value;
  const show = (html) =>
    page.ev((html) => {
      document.body.innerHTML = html;
      window.pressed = 0;
      document.querySelector("#idA_PWD_SwitchToRemoteNGC, #idSIButton9")?.addEventListener("click", () => (window.pressed += 1));
    }, html);
  const pressed = () => page.ev(() => window.pressed);
  const password = (value = "") =>
    `<input name="passwd" type="password" value="${value}"><a id="idA_PWD_SwitchToRemoteNGC" href="#">Use an app instead</a>`;

  await show(password());
  check("another site is left alone", (await run(true, "https://login.microsoftonline.com")) === null && (await pressed()) === 0);
  check("the phone is not asked without leave", (await run(false)) === null && (await pressed()) === 0);
  check("a password page goes on to the app, and says so", (await run()) === true && (await pressed()) === 1);
  await show(password("x"));
  check("a password someone types is left alone", (await run()) === null && (await pressed()) === 0);
  await show(`<div class="moveOffScreen">${password()}</div>`);
  check("a page not shown yet is left alone", (await run()) === null && (await pressed()) === 0);

  const confirm = (value) => `<input id="idSIButton9" type="button" value="${value}">`;
  await show(confirm("Send notification"));
  check("once the app was used, its request is sent", (await run(false)) === null && (await run()) === true && (await pressed()) === 1);
  await show(confirm("Send code"));
  check("a text message is never sent", (await run()) === null && (await pressed()) === 0);

  await show('<div id="idRemoteNGC_DisplaySign"> 42 </div>');
  check("the number without a password", (await run()) === "42");
  await show('<div id="idRichContext_DisplaySign">07</div>');
  check("the number after a password", (await run()) === "07");
  await show('<div id="idRichContext_DisplaySign" hidden>07</div>');
  check("a hidden number is none", (await run()) === null);
  await show('<div id="idRemoteNGC_DisplaySign">Wait</div>');
  check("other text is no number", (await run()) === null);
}
