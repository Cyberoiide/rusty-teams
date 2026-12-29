// The script that takes Microsoft's sign-in to the Authenticator app and reads its number
// (src/signin/authenticator.js), on a stand-in of Microsoft's page.
import { readFileSync } from "node:fs";
import { join } from "node:path";

const SCRIPT = readFileSync(join(import.meta.dirname, "../../../src/signin/authenticator.js"), "utf8");

export default async function ({ mock, page, check, start }) {
  await start();
  const run = async (origin = new URL(mock.url).origin) =>
    (await page.send("Runtime.evaluate", { expression: `${SCRIPT}(${JSON.stringify(origin)})`, returnByValue: true })).result.value;
  const show = (html) =>
    page.ev((html) => {
      document.body.innerHTML = html;
      window.pressed = 0;
      document.querySelector("#idA_PWD_SwitchToRemoteNGC")?.addEventListener("click", () => (window.pressed += 1));
    }, html);
  const pressed = () => page.ev(() => window.pressed);
  const later = () => page.ev(() => sessionStorage.setItem("rusty-teams.asked-app", String(Date.now() - 601000)));
  const password = (value = "") =>
    `<input name="passwd" type="password" value="${value}"><a id="idA_PWD_SwitchToRemoteNGC" href="#">Use an app instead</a>`;

  await show(password());
  check("another site is left alone", (await run("https://login.microsoftonline.com")) === null && (await pressed()) === 0);
  check("a password page goes on to the app", (await run()) === null && (await pressed()) === 1);
  await run();
  await show(password());
  await run();
  check("the phone is asked once, also when the page comes again", (await pressed()) === 0);
  await later();
  await show(password("x"));
  await run();
  check("a password someone types is left alone", (await pressed()) === 0);
  await show(`<div class="moveOffScreen">${password()}</div>`);
  await run();
  check("a page not shown yet is left alone", (await pressed()) === 0);
  await show(password());
  await run();
  check("ten minutes later the phone is asked again", (await pressed()) === 1);

  await show('<div id="idRemoteNGC_DisplaySign"> 42 </div>');
  check("the number without a password", (await run()) === "42");
  await show('<div id="idRichContext_DisplaySign">07</div>');
  check("the number after a password", (await run()) === "07");
  await show('<div id="idRichContext_DisplaySign" hidden>07</div>');
  check("a hidden number is none", (await run()) === null);
  await show('<div id="idRemoteNGC_DisplaySign">Wait</div>');
  check("other text is no number", (await run()) === null);
}
