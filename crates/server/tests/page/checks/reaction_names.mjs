// Who reacted: hover or keyboard focus on a reaction shows the names over it, inside the window,
// and the press on the pill still reaches it.
const MANY = ["You", "<img src=x>", ...Array.from({ length: 10 }, (_, i) => `Person Number ${i + 3}`)];
const PATH = "/api/chats/c1/messages/m119/reactions/";

export default async function ({ mock, page, check, quiet, start, openChat }) {
  Object.assign(mock.chats.c1.messages[119], {
    reactions: [
      { emoji: "👍", count: 2, mine: false, supported: true, names: ["Ann Other", "Bo Third"] },
      // One the reader cannot press: its pill is disabled.
      { emoji: "🦩", count: 12, mine: true, supported: false, names: MANY },
    ],
  });
  mock.route("PUT", new RegExp(`^${PATH}`), () => ({ status: 204 }));
  const pill = (i) => `document.querySelectorAll(".reaction")[${i}]`;
  // Scrolled to first: a narrow window leaves it out of sight, and a scroll closes the popup.
  const centre = (i) =>
    page.ev(`(async () => {
      ${pill(i)}.scrollIntoView({ block: "center" });
      for (let frame = 0; frame < 2; frame++) await new Promise(requestAnimationFrame);
      const box = ${pill(i)}.getBoundingClientRect();
      return [box.x + box.width / 2, box.y + box.height / 2];
    })()`);
  const mouse = async (type, [x, y], more = {}) => page.send("Input.dispatchMouseEvent", { type, x, y, ...more });
  const hover = async (i) => mouse("mouseMoved", await centre(i));
  const away = () => mouse("mouseMoved", [2, 2]);
  const key = async (name, code) => {
    for (const type of ["keyDown", "keyUp"]) await page.send("Input.dispatchKeyEvent", { type, key: name, code: name, windowsVirtualKeyCode: code });
  };
  // What is shown over a pill, or null.
  const shown = () =>
    page.ev(() => {
      const node = document.querySelector(".hint:popover-open");
      if (!node) return null;
      const box = node.getBoundingClientRect();
      return {
        lines: [...node.querySelector(".reaction-who").children].map((line) => line.textContent),
        markup: node.querySelectorAll("img").length,
        inside: box.left >= 0 && box.top >= 0 && box.right <= document.documentElement.clientWidth && box.bottom <= innerHeight,
      };
    });
  const onTop = async (i) => {
    const [x, y] = await centre(i);
    return page.ev(`${pill(i)}.contains(document.elementFromPoint(${x}, ${y}))`);
  };

  await start();
  await openChat("c1");
  const label = await page.ev(`${pill(0)}.getAttribute("aria-label")`);
  check("a screen reader gets the names", label === "👍 2: Ann Other, Bo Third", label);

  for (const [width, height, phone] of [[1440, 900, false], [390, 844, true]]) {
    await page.size(width, height, phone);
    await quiet();
    // A busy machine lays the new size out after the page has gone quiet.
    await page.until(async () => {
      const node = document.querySelector(".reaction");
      node.scrollIntoView({ block: "center" });
      const before = node.getBoundingClientRect();
      await new Promise((resolve) => setTimeout(resolve, 200));
      const box = node.getBoundingClientRect();
      return box.x === before.x && box.y === before.y && node.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
    });
    await hover(0);
    let hint = await shown();
    check(`${width}: hover shows the emoji and the names`, hint?.lines.join("|") === "👍|Ann Other|Bo Third", hint);
    check(`${width}: inside the window`, hint?.inside === true, hint);
    check(`${width}: the pill is still what a press there hits`, await onTop(0));
    await away();
    check(`${width}: gone when the mouse leaves`, (await shown()) === null);
    await hover(1);
    hint = await shown();
    check(
      `${width}: a disabled pill too, ten names and how many more, markup as text`,
      hint?.lines.join("|") === ["🦩", ...MANY.slice(0, 10), "+2 more"].join("|") && hint.markup === 0,
      hint,
    );
    check(`${width}: the long one inside the window`, hint?.inside === true, hint);
    await away();
  }

  await page.size(1440, 900);
  await quiet();
  await page.ev(`document.querySelector(".composer-input").focus()`);
  await key("Shift", 16);
  await page.ev(`${pill(0)}.focus()`);
  await quiet();
  let hint = await shown();
  check("keyboard focus shows the names", hint?.lines.join("|") === "👍|Ann Other|Bo Third", hint);
  await key("Escape", 27);
  check("Escape hides them", (await shown()) === null);
  await page.ev(`${pill(0)}.blur()`);

  // Tab can reach a pill that is out of sight: the scroll that brings it in must not close the popup.
  await page.ev(async () => {
    document.querySelector(".timeline").scrollTop = 0;
    for (let frame = 0; frame < 2; frame++) await new Promise(requestAnimationFrame);
  });
  await page.ev(`${pill(0)}.focus()`);
  await quiet();
  hint = await shown();
  check("focus on a pill out of sight shows the names", hint?.inside === true, hint);
  await page.ev(`${pill(0)}.blur()`);

  // A window too short for the long popup above or below the pill.
  await page.size(844, 340);
  await quiet();
  await hover(1);
  hint = await shown();
  check("short window: the popup is inside it", hint?.inside === true, hint);
  await away();
  await page.size(1440, 900);
  await quiet();

  mock.take();
  const at = await centre(0);
  await mouse("mouseMoved", at);
  for (const type of ["mousePressed", "mouseReleased"]) await mouse(type, at, { button: "left", clickCount: 1 });
  await quiet();
  const writes = mock.take().filter((call) => call.line.startsWith("PUT "));
  check("a press still reacts, once", writes.length === 1 && writes[0].line === `PUT ${PATH}${encodeURIComponent("👍")}`, writes);
}
