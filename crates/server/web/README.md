# Adding a feature to the web app

A feature lives in its own files and adds itself through the hooks below. The other files are shared: when a hook is missing, add it in a small commit of its own.

| Part | Your files |
|---|---|
| Server | `src/web/features/<name>.rs` |
| Page | `web/features/<name>/<name>.js`, `<name>.css`, and any file beside them |
| Checks | tests in your Rust module, `tests/page/checks/<name>.mjs` |

Every file under `web/` is served at its path, except `.md`; a type that `content_type` in `build.rs` does not know needs a line there. All of `crates/app/assets/symbols/` is at `/symbols/`, the emoji tables at `/data/emoticons.tsv` (Teams emoticons) and `/data/emoji-en.tsv` (Unicode emoji, shortcodes and keywords). The page itself gets them differently: `index.html` loads its scripts from `/v/<build hash>/<path>`, kept a year, so a new build is fetched whole and an old page keeps getting today's file uncached. Its stylesheets are joined at build time, in their order, into one `/page.css`: list a new one in `index.html` as a line of its own starting `<link rel="stylesheet" href="`, name every `url()` from the root (`url(/fonts/…)`), and use no `@import`; the build refuses both. No HTML strings (a test refuses `innerHTML` and the like), no inline scripts, nothing from another host: the CSP allows only `'self'`, plus `data:` and `blob:` pictures and `blob:` video.

## Server

`impl super::Feature for Feature` in your module takes any of these. They run in the caller's task: spawn what has to wait.

```rust
fn routes(&self) -> Router<Arc<WebState>> { Router::new().route("/api/chats/{id}/pins", get(pins)) }
fn tables(&self) -> &'static str { "CREATE TABLE IF NOT EXISTS emoji (name TEXT PRIMARY KEY);" }
fn demo(&self, state: &Arc<WebState>) -> store::Result<()> { crate::demo::add_chat(&state.store, &CHAT)?; Ok(()) }
fn start(&self, state: &Arc<WebState>) { tokio::spawn(watch(state.clone())); }   // once Teams is signed in
fn realtime(&self, state: &Arc<WebState>, event: &RealtimeEvent) { }             // typing, receipts, presence, pins
fn core_event(&self, state: &Arc<WebState>, event: &CoreEvent) { }               // what the sync engine tells
fn arrived(&self, state: &Arc<WebState>, chat: &str, message_id: &str, is_new: bool) { }
fn decorate(&self, state: &Arc<WebState>, record: &MessageRecord, message: &mut Map<String, Value>) { message.insert("subject".into(), json!(record.subject)); }
```

- **Routes** sit behind the session cookie. Path parameters are named `{id}` (chat) and `{mid}` (message) as elsewhere, or the server panics at start. Every write is JSON. Uploads send base64 in JSON and set `DefaultBodyLimit::max(..)` on their own route (4/3 of the cap plus slack). Answers: `json`, `error`, `refused`, `write_failed`, `not_found`, `failed`, `picture`, `sent_answer`, `query`, `time` in `web/api.rs`; `message_json` makes a message for the page.
- **Engine calls** go in your `Calls` trait, once in the trait and once in `for_engines!`:
  ```rust
  pub trait Calls: Send + Sync { fn pins<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Vec<Pin>>>; }
  for_engines!(impl Calls { fn pins<'a>(&'a self, chat: &'a str) -> BoxFuture<'a, Result<Vec<Pin>>> { Box::pin(self.chat_pins(chat)) } });
  ```
  Call them on `teams(&state)` of your module, never on `state.engine`: there, two features with a call of one name clash. `None` means not signed in: answer `refused(Failure::NotSignedIn)`.
- **`send_once(&state, chat, id, work).await`** for every write that must not happen twice. `id` comes from the page (`sendId()`), `work` is a future that gives `Sent` and does everything, uploads included: a repeated request drops its own `work`. `Sent::from(result)` takes a `teams_core::Result<String>` with the id of what was made. `chat` is told as changed; `""` for none. Answer with `sent_answer(sent)`; refuse ids over `MAX_SEND_ID_BYTES`.
- **`custom_emoji::outgoing_html(&state, chat, html).await`** inside `work`, for every message the user wrote: send, reply, edit, post. `Ok((html, ams))` gives the AMS object ids the HTML shows: put them in `MessageExtras::ams_references` of the send call (`composer::Calls::send(chat, html, mentions, &extras)`), and pass the same `ams: &[String]` on any reply, post or edit call you declare. An `Err(failure)` is `Sent::No(failure)`. `send_message` in `features/composer.rs` shows both.
- **State**: `state.db()` is `web.db` (never held across an `await`), `state.ext::<MyType>()` one value of your own type in memory, `state.session` the `Session` for `chatsvc` and `graph` clients, `state.store`, `state.source`. `state.demo`: answer reads with fixtures; writes answer 503 by themselves.
- **Tell the page**: `state.changes.send(Change::Chat(id))`, `Change::List`, or `Change::Event { kind: "typing", data: json!({...}) }` for your `live` handler. No message text in it.
- **Demo chats** are older than 3000 minutes. `add_chat` gives its messages; change them and store them again with `demo::save_messages`.
- **Tests**: `web/testing.rs` has `start_demo()`, `start_live(&fake, config)`, `get_json`, `write`.
- Only for the sign-in: `signin_embed::boot(&runtime, session)` runs at server start, `runtime.web` is the `WebState`. The cookie check is still inside `require_session` of `web/session.rs`.

## Page

Push to the slots of `registry.js` while your module loads. Each entry has an `id`, and may have `order` (100 without one) and `visible(...)`, which gets what the entry's other calls get. `icon` is a file name in `/symbols/`. `ctx` is where a message is: `{ chatId, message(id), refresh(), redraw(id) }`.

```js
import { api, sendId } from "../../api.js";
import { el, icon } from "../../dom.js";
import { app, handlers, headerTabs, live, messageActions, rail, views } from "../../registry.js";
```

| Slot | Example |
|---|---|
| `views` | `views.push({ id: "calendar", create: () => ({ list, main, open(parts) {}, close() {} }) })`. Address `#/calendar/<part>/…`. `list` (`el("aside", "island sidebar", …)`) stands beside the rail, `main` (`el("main", "island", …)`) fills the rest; either may be missing. A phone shows `main` when there are parts or no `list`: give it a `.back-link`. Made once, `open` runs on each address change. |
| `rail` | `rail.push({ id: "calendar", order: 40, label: "Calendar", icon: "calendar_month", activeIcon: "calendar_month_fill", badge: () => 3 })`. `id` is the view. Orders: activity 10, chat 20, teams 30, calendar 40, calls 50, mail 60. `badge` gives a number, `true` for a dot, or 0; call `app.drawRail()` when it changes. The chat's own: `rail.find(({ id }) => id === "chat").badge = …`, from a callback. |
| `accountMenu` | `accountMenu.push({ id: "status", label: "Available", icon: "status_available", run(anchor) {} })`, or `node: (close) => …` for a line of its own |
| `settings` | `settings.push({ id: "theme", title: "Theme", create: () => el("div", …) })`, a section of `#/settings` |
| `shortcuts` | `shortcuts.push({ id: "search", keys: "mod+k", label: "Search", run() {} })`. `mod` (Ctrl or Cmd), `alt`, `shift`, then the key, in this order. Without `mod` not while typing. |
| `live` | `live.push({ id: "typing", type: "typing", handle: ({ data }) => {} })`. From the server: your `Change::Event`, `changed` (`chat` is an id or `null` for the list), `photos`, `notify` (`data.id`, `kind`, `chat`, no text: notify_sounds plays and shows it). From the page: `connected` (live updates start: what was fetched before may be old), `resync` (they were away, fetch again), `status` (`data.teams_signed_in`). |
| `chatMenu` | `chatMenu.push({ id: "mute", label: (chat) => chat.muted ? "Unmute" : "Mute", icon: "notifications_off", danger: false, run(chat, anchor) {} })`, by right click or long press |
| `sidebarSections` | `sidebarSections.push({ id: "quick", create: () => el("div", …) })`, above the chat list |
| `faces` | `faces.push({ id: "presence", draw: (face, userId, size) => face })`: gives the avatar back, or a wrapper with the same `style.width` |
| `headerActions` | `headerActions.push({ id: "call", label: "Call", icon: "call", run(chat, button) {} })` |
| `headerTabs` | `headerTabs.push({ id: "shared", label: "Shared", create: (chat) => ({ element, close() {} }) })`. It covers the messages, which are not marked read meanwhile. |
| `strips` | `strips.push({ id: "pins", place: "top", create: () => ({ element, setChat(chat) {} }) })`: a line under the header (`top`) or above the message box (`bottom`). `setChat` runs again after each list refresh; hide the element yourself. |
| `messageActions` | `messageActions.push({ id: "reply", order: 10, label: "Reply", icon: "reply", quick: true, run(message, ctx, anchor) {} })`. `quick` also puts it on the hover bar. `label` may be a function of the message; `node: (message, ctx, close) => …` is a line of its own; `danger`. |
| `messageParts` | `messageParts.push({ id: "files", place: "bottom", draw: (message, ctx, bubble) => node \|\| null })`. Places: `top` and `bottom` of the bubble, `meta` (beside the time, drawn twice), `under` the bubble, `deleted`, `system`. For `top`, `bottom` and `under` the body is in `bubble` already, so `bubble.querySelectorAll("img.inline-image")` works. |
| `reactionRenderers` | `reactionRenderers.push({ id: "own", matches: (reaction) => reaction.emoji.startsWith("tlcustom-"), draw: (reaction, message, ctx) => node, toggle(message, reaction, ctx) {} })`. With `toggle` the pill can be pressed. |
| `spanRenderers` | `spanRenderers.push({ id: "emoji", draw: (span) => node })`: `id` is the span's `t`; replaces the drawing in `spans.js` |
| `composerButtons` | `composerButtons.push({ id: "attach", label: "Attach", icon: "attach_file", run(composer, button) {} })` |
| `composerParts` | `composerParts.push({ id: "tray", place: "above", create: (composer) => node })`: in the box, `above` or `below` the text. `null` for a part that only sets something up. |
| `composerHooks` | `composerHooks.push({ id: "mentions", chat(composer) {}, input(composer, event) {}, keydown: (composer, event) => open, ready: (composer) => chips.length > 0, payload: (composer, payload) => ({ mentions }), done(composer, { outcome, code, payload, chatId, key }) {}, drawn(composer) {}, restored(composer, { key, text }) {} })`, all optional. `keydown` true keeps the key, Enter included, from the box. `ready` allows a send without text, `busy` true holds any send back (an upload still going). `payload` adds to `{ text, id }`. `outcome` is `"sent"`, `"not sent"` or `"maybe sent"`. `code` is the server's error code. `drawn`: the box shows another chat, mode or draft. `restored`: the user put the text of a "maybe sent" back. `event.isTrusted` tells real typing. |

`visible` of the composer slots, `strips` and `sidebarSections` is asked once, when the page is built. `handlers` holds one function each: `openSearch()` (the title bar), `signIn()` (the signed-out notice), `clock(date)` and `date(date, "short" | "long")` (time labels; then `app.redraw()`), `firstDay()` (the first day of a week: 0 is Sunday; Monday without it).

**A row is drawn again** whenever its message changes. Keep what must outlive that in your module, by message id (`const open = new Map()`), draw it in a `messageParts` entry, and call `ctx.redraw(message.id)`. A node you keep and give back again is moved, not rebuilt. Menus and dialogs are not inside the row, so they stay open.

**`app`** is the running page, for use inside callbacks: `me`, `chats()`, `chat(id)`, `refreshList()`, `drawRail()`, `redraw()`, `teamsSignedIn()`, `root`, `islands` (append an `.island` for a side panel), `failed(error)` (give it every failed call), and
- `app.conversation`: `current()`, `message(id)`, `refresh()`, `redraw(id)`, `reveal(messageId)`, `showTab(id)` (a `headerTabs` id, or `"chat"`), `keepUnread(kept = true, again = true)` (after "mark as unread"; `false` when that failed; gives whether it was kept unread before; `again` false does not mark read again what was marked before). `chatHref(id, messageId)` of `dom.js` is the address of a message.
- `app.composer`: `chatId`, `key`, `kind` (`"chat"`), `mode` (what `setMode` gave, or `null`), `input`, `sendButton`, `insert(text)`, `submit()`, `refresh()`, `setMode({ title, preview, initialText, submit(payload) })`. With `initialText` it is an edit and the draft waits; without, a reply that keeps the draft. `setMode(null)` ends it.

**Channels** reuse `messageItems(messages, ctx)` of `message.js` with `keyedChildren(parent).draw(items)` of `dom.js`, and `createComposer({ send(chatId, payload) {}, placeholder, sendLabel: "Post to General", enterSends: false, kind: "channel" })` with `setChat(channelId, draftKey)`. The composer feature serves only `kind: "chat"` boxes. Its buttons carry `data-button="<id>"`; on a phone they fold into its "+" menu.

**`api(method, path, body)`**: JSON in and out; an upload sends its bytes as base64 in the JSON. Errors have `status` and `code`.

**People search** for any feature (chat-list serves it): `GET /api/people?q=<text>` (1 to 100 characters) gives `{ "people": [{ "id", "name", "mail", "title" }], "partial": false }`, at most 20: the people of stored chats first, then the directory's when Teams is signed in. `partial` is `true` when the directory took longer than 10 seconds: the same search again gets its answer, so say that instead of "nobody found". `mail` and `title` may be `null`; `id` is the user id that `POST /api/chats` and the members routes take.

**`ui.js`**: `menu(anchor, [{ label, icon, run, danger, checked, disabled }, null, { node }])`, `popup(anchor, node, onClose)`, `dialog({ title, body, actions: [{ label, primary, danger, disabled, run }], small, onClose })`, `await confirm({ title, text, action, danger })` (its button does nothing for 400 ms after it opens), `toast(text, { label, run })`, `await pickChats({ title, action, max, search: async (text) => rows })` (rows or `null`), `onLongPress(node, open)`. An anchor is an element or `{ x, y }`.

**`pickEmoji(anchor)`** of `features/custom_emoji/picker.js` gives `{ glyph }`, `{ custom: name }` or `null`.

Styles: colours only from `theme.css`, a phone is `@media (max-width: 699px)`, `hidden` always hides. Start every class with your feature's name.

`tests/page/checks/hooks.mjs` uses most slots in a few lines each.
