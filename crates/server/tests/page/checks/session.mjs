// The token form, the /signin notice, and an SSO proxy whose login expires.
const PROXIES = {
  redirect: { status: 302, headers: { location: "http://localhost:9/login" } },
  "html 401": { status: 401, headers: { "content-type": "text/html" }, body: "<h1>Log in</h1>" },
};

export default async function ({ mock, page, check, quiet, openChat, count }) {
  const hasForm = () => document.querySelector("form.token-form") !== null;
  mock.route("GET", "/api/status", () => ({ body: { teams_signed_in: false, me: { id: "me", name: "Dana Demo" } } }));
  await page.send("Page.navigate", { url: mock.url });
  check("401 shows the token form", await page.until(hasForm));
  await page.ev(() => {
    document.querySelector("form.token-form input").value = "demo";
    document.querySelector("form.token-form button").click();
  });
  check("the token form leads to the app", await page.until(() => document.querySelector(".sidebar") !== null));
  const notice = await page.ev(() => {
    const node = document.querySelector(".sidebar-notice");
    return [node.hidden, node.textContent, node.querySelector("a").getAttribute("href")];
  });
  check("Teams signed out: a notice links to /signin", notice.join() === "false,Sign in to Teams at /signin,/signin", notice);

  await openChat("c1");
  const type = (typed) =>
    page.ev((value) => {
      const input = document.querySelector(".composer-input");
      input.value = value;
      input.dispatchEvent(new Event("input"));
    }, typed);
  const forget = () => page.ev(() => sessionStorage.removeItem("rt.login-reload"));
  for (const [name, answer] of Object.entries(PROXIES)) {
    await forget();
    await type("draft before login");
    mock.proxy = answer;
    // Loading the page brings the login back.
    const undo = mock.route("GET", "/", () => void (mock.proxy = null));
    mock.take();
    await page.ev(() => document.querySelector(".composer-send").click());
    await page.until(() => document.querySelector(".composer-input")?.value === "draft before login");
    await quiet();
    undo();
    const [draft, problem] = await page.ev(() => [
      document.querySelector(".composer-input").value,
      document.querySelector(".composer-problem").hidden,
    ]);
    const loads = count(mock.take(), "GET /");
    check(`${name}: reloads once, the draft is kept`, loads === 1 && draft === "draft before login" && problem, [loads, draft]);

    await forget();
    mock.proxy = answer;
    await type("another");
    await page.ev(() => document.querySelector(".composer-send").click());
    const stuck = await page.until(
      () => document.querySelector(".login-notice button")?.textContent === "Reload" && !document.querySelector("form.token-form"),
    );
    await quiet();
    const again = count(mock.take(), "GET /");
    check(`${name}: a reload that does not help shows a notice`, stuck && again === 1, [stuck, again]);
    mock.proxy = null;
    await page.ev(() => document.querySelector(".login-notice button").click());
    const back = await page.until(() => document.querySelector(".sidebar") && !document.querySelector(".login-notice"));
    check(`${name}: its button gets back in`, back);
    await quiet();
  }

  mock.session = "two";
  mock.arrive("c1");
  check("an ended session shows the token form", await page.until(hasForm));
}
