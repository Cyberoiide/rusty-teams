// The Mail tab: the folders beside the rail, then a folder's mail and the one that is open
// (`#/mail/<folder>/<id>`). Read-only: it never writes, so nothing is marked read. Mail is hostile:
// its HTML is only ever in the sandboxed frame of `/api/mail/body?id=`; everything else from it
// goes in as text.
import { api } from "../../api.js";
import { el, icon } from "../../dom.js";
import { app, guard, handlers, rail, views } from "../../registry.js";
import { clock, dayLabel, listTime } from "../../time.js";

const INBOX = "inbox";
const FOLDER_ICONS = { inbox: "inbox", drafts: "draft", sentitems: "send", deleteditems: "delete", junkemail: "block" };
// No scripts, no same origin, no forms, no top navigation: a link may only open a tab of its own.
const SANDBOX = "allow-popups allow-popups-to-escape-sandbox";
const KB = 1024;

let inboxUnread = 0;
rail.push({ id: "mail", order: 60, label: "Mail", icon: "mail", activeIcon: "mail", badge: () => inboxUnread });
views.push({
  id: "mail",
  create: () => guard(createMail, { main: el("main", "island mail-main", el("p", "mail-status", "Mail could not start.")), open() {} }),
});

const mailHref = (...parts) => ["#/mail", ...parts.map(encodeURIComponent)].join("/");
// Ids go in the query: they hold `/`, which a proxy may refuse or rewrite as `%2F`.
const mailPath = (route, params) => `/api/mail/${route}?${new URLSearchParams(params)}`;
const status = (text) => el("p", "mail-status", text);

function size(bytes) {
  if (!(bytes >= 0)) return "";
  if (bytes < KB) return `${bytes} B`;
  if (bytes < KB * KB) return `${Math.round(bytes / KB)} KB`;
  return `${(bytes / KB / KB).toFixed(1)} MB`;
}

function when(iso) {
  if (!iso) return "";
  const date = new Date(iso);
  return `${dayLabel(date)} ${clock(date)}`;
}

const nameOf = (who) => (who && (who.name || who.address)) || "";

function backLink(href, label) {
  const back = el("a", "back-link", icon("arrow_back", 24));
  back.href = href;
  back.setAttribute("aria-label", label);
  return back;
}

// What a failed call leaves on the screen; the page hears of it too.
function problem(error, what) {
  app.failed(error);
  if (error && error.code !== "teams not signed in") return status(`Could not load ${what}.`);
  if (!handlers.signIn) return status("Sign in to Teams to see your mail.");
  const button = el("button", "notice-action", "Sign in to Teams");
  button.type = "button";
  button.addEventListener("click", () => handlers.signIn());
  return el("p", "mail-status", button, " to see your mail.");
}

function createMail() {
  const folderList = el("nav", "mail-scroll");
  folderList.setAttribute("aria-label", "Mail folders");
  const list = el("aside", "island sidebar mail-folders", el("div", "page-header", el("h1", "page-title", "Mail")), folderList);

  const listTitle = el("h1", "page-title");
  const rows = el("div", "mail-rows");
  const listStatus = el("div");
  const more = el("button", "mail-more", "Load more");
  more.type = "button";
  more.hidden = true;
  const listPane = el(
    "section",
    "mail-list",
    el("div", "page-header", backLink("#/mail", "Back to folders"), listTitle),
    el("div", "mail-scroll", rows, listStatus, more),
  );
  const reader = el("section", "mail-reader");
  const main = el("main", "island mail-main", listPane, reader);

  let folders = null;
  let folder = null;
  let opened;
  let lastReceived = null;
  // A newer list or mail makes the answers to older calls stale.
  let listTicket = 0;
  let readTicket = 0;

  const isFolder = (entry) => entry.id === folder || entry.wellKnown === folder;
  const folderName = () => folders?.find(isFolder)?.name || (folder === INBOX ? "Inbox" : "");

  function mark(parent, yes) {
    for (const node of parent.children) {
      const on = yes(node.dataset.id);
      node.classList.toggle("mail-selected", on);
      if (on) node.setAttribute("aria-current", "page");
      else node.removeAttribute("aria-current");
    }
  }

  function selectFolder() {
    mark(folderList, (id) => folders?.some((entry) => entry.id === id && isFolder(entry)));
    listTitle.textContent = folderName();
  }

  function folderRow(entry) {
    const node = el(
      "a",
      ["mail-folder", entry.unread > 0 ? "mail-unread" : "", entry.parent ? "mail-subfolder" : ""].filter(Boolean).join(" "),
      icon(FOLDER_ICONS[entry.wellKnown] || "folder", 20),
      el("span", "mail-folder-name", entry.name || ""),
      entry.unread > 0 ? el("span", "mail-folder-count", String(entry.unread)) : null,
    );
    node.href = mailHref(entry.id);
    node.dataset.id = entry.id;
    return node;
  }

  async function loadFolders() {
    folders = [];
    folderList.replaceChildren(status("Loading folders"));
    try {
      ({ folders } = await api("GET", "/api/mail/folders"));
    } catch (error) {
      folders = null;
      folderList.replaceChildren(problem(error, "your folders"));
      return;
    }
    folderList.replaceChildren(...folders.map(folderRow));
    selectFolder();
    inboxUnread = folders.find((entry) => entry.wellKnown === INBOX)?.unread || 0;
    app.drawRail();
  }

  function messageRow(message) {
    const clip = message.hasAttachments ? icon("attach_file", 14) : null;
    if (clip) {
      clip.setAttribute("role", "img");
      clip.setAttribute("aria-label", "Has attachments");
    }
    const node = el(
      "a",
      message.isRead ? "mail-row" : "mail-row mail-unread",
      el(
        "span",
        "mail-row-line",
        el("span", "mail-sender", nameOf(message.from) || "(no sender)"),
        el("span", "mail-time", listTime(message.received)),
      ),
      el("span", "mail-row-line", el("span", "mail-row-subject", message.subject || "(no subject)"), clip),
      el("span", "mail-preview", message.preview || ""),
    );
    node.href = mailHref(folder, message.id);
    node.dataset.id = message.id;
    return node;
  }

  // The first page of the folder, or with `before` the next one.
  async function loadList(before = null) {
    const ticket = ++listTicket;
    const query = new URLSearchParams({ folder });
    if (before) query.set("before", before);
    else rows.replaceChildren();
    more.hidden = true;
    listStatus.replaceChildren(status("Loading"));
    try {
      const page = await api("GET", `/api/mail?${query}`);
      if (ticket !== listTicket) return;
      rows.append(...page.messages.map(messageRow));
      mark(rows, (id) => id === opened);
      lastReceived = page.messages.at(-1)?.received || lastReceived;
      listStatus.replaceChildren(rows.children.length === 0 ? status("No mail here.") : "");
      more.hidden = !page.more || !lastReceived;
    } catch (error) {
      if (ticket !== listTicket) return;
      listStatus.replaceChildren(problem(error, "this folder"));
      more.hidden = !before;
    }
  }
  more.addEventListener("click", () => loadList(lastReceived));

  function attachment(mailId, file) {
    const parts = [icon("attach_file", 16), el("span", "mail-attachment-name", file.name || ""), el("span", "mail-attachment-size", size(file.size))];
    // A mail or an event attached to the mail is no file to download.
    if (!file.file) return el("span", "mail-attachment", ...parts);
    const link = el("a", "mail-attachment", ...parts);
    link.href = mailPath("attachment", { id: mailId, aid: file.id });
    link.setAttribute("download", "");
    return link;
  }

  function recipients(label, people) {
    if (!people || people.length === 0) return null;
    return el("div", "mail-line", `${label}: ${people.map(nameOf).filter(Boolean).join("; ")}`);
  }

  function header(subject) {
    return el("div", "page-header mail-reader-header", backLink(mailHref(folder), "Back to the folder"), el("h1", "page-title mail-subject", subject));
  }

  function readerParts(id, mail) {
    const frame = el("iframe", "mail-frame");
    frame.setAttribute("sandbox", SANDBOX);
    frame.referrerPolicy = "no-referrer";
    frame.title = "Message body";
    frame.src = mailPath("body", { id });
    const from = mail.from || {};
    const files = (mail.attachments || []).filter((file) => !file.inline);
    return [
      header(mail.subject || "(no subject)"),
      el(
        "div",
        "mail-meta",
        el("div", "mail-line", el("span", "mail-from", from.name || ""), from.address ? el("span", "mail-address", from.address) : null),
        recipients("To", mail.to),
        recipients("Cc", mail.cc),
        el("div", "mail-line", when(mail.received)),
      ),
      files.length > 0 ? el("div", "mail-attachments", ...files.map((file) => attachment(id, file))) : null,
      frame,
    ];
  }

  async function read(id) {
    const ticket = ++readTicket;
    opened = id;
    mark(rows, (row) => row === id);
    main.classList.toggle("mail-reading", id !== null);
    if (id === null) return void reader.replaceChildren(el("p", "mail-empty", "Select an item to read"));
    reader.replaceChildren(header(""), status("Loading"));
    try {
      const mail = await api("GET", mailPath("message", { id }));
      if (ticket === readTicket) reader.replaceChildren(...readerParts(id, mail).filter(Boolean));
    } catch (error) {
      if (ticket === readTicket) reader.replaceChildren(header(""), problem(error, "this mail"));
    }
  }

  function open([part = INBOX, id = null]) {
    if (folders === null) loadFolders();
    if (part !== folder) {
      folder = part;
      lastReceived = null;
      selectFolder();
      loadList();
    }
    if (id !== opened) read(id);
  }

  return {
    list,
    main,
    open: (parts) => guard(() => open(parts)),
    // Back on the tab, everything is fetched again.
    close() {
      folders = null;
      folder = null;
      opened = undefined;
    },
  };
}
