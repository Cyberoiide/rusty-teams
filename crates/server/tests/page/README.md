# Checks of the web app's page

`node crates/server/tests/page/run.mjs` drives the real page in a headless Chromium (`$CHROMIUM`, else `chromium` on the PATH) over a mock server. It needs Node 20.11 or later and no packages, prints PASS and FAIL lines, and exits with 1 on a failure.

To add a check, write `checks/<feature>.mjs`: `export default async function ({ mock, page, check, quiet, start, openChat }) { … }`. Each file gets its own mock server and browser profile; `run.mjs` and `mock.mjs` say what else there is.
`mock.route("GET", "/api/x", () => ({ body: {} }))` answers a call in that file. An `export function routes(mock) { … }` adds routes for every file, for a call the page always makes.
`mock.chats.c3 = chat("c3", "My chat", (i) => text(`line ${i}`), { muted: true })` adds a chat of your own (`chat`, `text` and `message` come from `../mock.mjs`), and `page.size(390, 844, true)` makes the page a phone.
Use invented data only, and `await quiet()` rather than a fixed sleep: it waits until the page has nothing more to ask.
`run.mjs` sets `TZ` so that it is about noon local time, at any hour: a check that needs another zone sets it with `Emulation.setTimezoneOverride`.

Demo screenshots, 390x844 (list and chat) and 1440x900: start `cargo run -p teams-server -- --demo --listen 127.0.0.1:40699`, then run
`node crates/server/tests/page/shot.mjs http://127.0.0.1:40699 <folder>`.
For other pages, add their addresses: `… <folder> "#/calendar" "#/settings"` takes each on a phone and on a desktop.

Timings of the core loop (load, open, switch, send, scroll), on a desktop and on a throttled phone: `node crates/server/tests/page/bench.mjs` over the mock with chats sized like a real account, or `node crates/server/tests/page/bench.mjs http://127.0.0.1:40699` for the loads of a running `--demo` server. Never against a real account: opening a chat marks it read.
