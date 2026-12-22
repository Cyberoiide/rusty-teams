// A fake teams-server on a free port: the real page files, and the API over invented chats.
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import http from "node:http";
import { extname, join } from "node:path";

const SERVER = join(import.meta.dirname, "../..");
const ART = join(SERVER, "../app/assets");
const TYPES = {
  ".css": "text/css",
  ".html": "text/html",
  ".js": "text/javascript",
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".tsv": "text/tab-separated-values",
  ".ttf": "font/ttf",
  ".webmanifest": "application/manifest+json",
};
const CSP = /const CSP: &str = "([^"]+)"/.exec(readFileSync(join(SERVER, "src/web/mod.rs"), "utf8"))[1];
const WEBSOCKET_KEY = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const START = Date.now() - 200 * 60000;
const ME = { id: "me", name: "Dana Demo" };
const ANN = { id: "u1", name: "Ann Other" };

export const text = (v) => [{ t: "text", v }];

// Message `i` of a chat, one a minute, every third my own. `more` replaces fields.
export function message(i, more = {}) {
  const sender = i % 3 === 0 ? ME : ANN;
  return {
    id: `m${i}`,
    sender_id: sender.id,
    sender_name: sender.name,
    at: new Date(START + i * 60000).toISOString(),
    own: sender === ME,
    edited: false,
    deleted: false,
    system: null,
    spans: text(`message ${i}`),
    reactions: [],
    images: [],
    ...more,
  };
}

// A chat of 120 messages, for `mock.chats`. `row` replaces fields of its row in the chat list.
export function chat(id, title, spans = (i) => text(`message ${i}`), row = {}) {
  return {
    row,
    id,
    title,
    unread: true,
    // The time in the chat list, when it is not the newest message's.
    at: null,
    messages: Array.from({ length: 120 }, (_, i) => message(i, { spans: spans(i) })),
    // Messages Teams has and the store lacks, until a sync.
    missed: [],
  };
}

function frame(value) {
  const data = Buffer.from(JSON.stringify(value));
  const size = data.length < 126 ? [data.length] : [126, data.length >> 8, data.length & 255];
  return Buffer.concat([Buffer.from([0x81, ...size]), data]);
}

function pageFile(path) {
  if (path === "/") return join(SERVER, "web/index.html");
  if (path === "/icon.png") return join(ART, "icon/teams-fast-256.png");
  if (path === "/data/emoticons.tsv") return join(ART, "emoticons.tsv");
  if (path.startsWith("/symbols/") || path.startsWith("/fonts/")) return join(ART, path);
  return join(SERVER, "web", path);
}

export async function startMock() {
  const routes = [];
  const sockets = new Set();
  let calls = [];
  let open = 0;
  let events = 0;

  const mock = {
    url: "",
    chats: {
      c1: chat("c1", "Ann Other"),
      c2: chat("c2", "Ben Sample", (i) => text(`other ${i}`)),
    },
    // The session the server takes. Another value ends the one the page has.
    session: "one",
    // An SSO proxy with an expired login: its answer to every API call.
    proxy: null,

    // Answers `method` calls to `path`, a string or a RegExp, before the routes added earlier.
    // `body` is the JSON sent, or a Buffer for an upload.
    // `answer({ url, params, body })` gives { status, body, headers }, { drop: true } to break the
    // connection, or nothing to leave the call to those. Returns a function that takes it back.
    route(method, path, answer) {
      const route = { method, path, answer };
      routes.unshift(route);
      return () => routes.splice(routes.indexOf(route), 1);
    },
    // Sends a live update to the open pages.
    tell(value) {
      events += 1;
      for (const socket of sockets) socket.write(frame(value));
    },
    // New messages, told the way the server does: several updates for each.
    arrive(id, count = 1, more = {}) {
      const { messages } = mock.chats[id];
      for (let k = 0; k < count; k++) messages.push(message(messages.length, more));
      mock.chats[id].unread = true;
      for (const change of [id, null, id]) mock.tell({ type: "changed", chat: change });
    },
    // A message that reached Teams and not the server: only the chat list has its time.
    miss(id) {
      const { messages, missed } = mock.chats[id];
      missed.push(message(messages.length + missed.length));
    },
    // The calls since the last take: { line: "GET /api/status", body }.
    take() {
      const taken = calls;
      calls = [];
      return taken;
    },
    // How many calls have no answer yet, and a number that changes with every call and update.
    traffic: () => ({ open, events }),
    async close() {
      for (const socket of sockets) socket.destroy();
      server.closeAllConnections();
      await new Promise((resolve) => server.close(resolve));
    },
  };

  const signedIn = (request) => (request.headers.cookie || "").includes(`rt_session=${mock.session}`);

  async function answerTo(request, url, body) {
    const isApi = url.pathname.startsWith("/api/");
    if (isApi && mock.proxy) return mock.proxy;
    if (isApi && url.pathname !== "/api/session" && !signedIn(request)) return { status: 401, body: { error: "sign in" } };
    for (const { method, path, answer } of [...routes]) {
      if (method !== request.method) continue;
      const match = typeof path === "string" ? path === url.pathname && [] : path.exec(url.pathname);
      const found = match && (await answer({ url, params: match.slice(1).map(decodeURIComponent), body }));
      if (found) return found;
    }
    if (isApi) return { status: 404, body: { error: "not found" } };
    try {
      const file = pageFile(url.pathname);
      const headers = { "content-type": TYPES[extname(file)], "content-security-policy": CSP };
      return { headers, body: readFileSync(file) };
    } catch {
      return { status: 404 };
    }
  }

  const server = http.createServer(async (request, response) => {
    const url = new URL(request.url, mock.url);
    open += 1;
    events += 1;
    response.once("close", () => {
      open -= 1;
      events += 1;
    });
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const sent = Buffer.concat(chunks);
    const upload = request.headers["content-type"] === "application/octet-stream";
    const body = upload ? sent : sent.length > 0 ? JSON.parse(sent) : null;
    if (url.pathname === "/" || url.pathname.startsWith("/api/")) {
      calls.push({ line: `${request.method} ${url.pathname}${url.search}`, body });
    }
    const answer = await answerTo(request, url, body);
    if (answer.drop) return void request.socket.destroy();
    const { status = 200, headers = {}, body: content } = answer;
    const plain = content === undefined || typeof content === "string" || Buffer.isBuffer(content);
    response.writeHead(status, { "content-type": "application/json", ...headers });
    response.end(plain ? content : JSON.stringify(content));
  });

  server.on("upgrade", (request, socket) => {
    events += 1;
    calls.push({ line: "SOCKET", body: null });
    socket.on("error", () => socket.destroy());
    if (mock.proxy) return void socket.end("HTTP/1.1 302 Found\r\nLocation: /login\r\n\r\n");
    if (!signedIn(request)) return void socket.end("HTTP/1.1 401 Unauthorized\r\n\r\n");
    const accept = createHash("sha1").update(request.headers["sec-websocket-key"] + WEBSOCKET_KEY).digest("base64");
    socket.write(
      `HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );
    sockets.add(socket);
    socket.on("close", () => sockets.delete(socket));
    // The page only ever sends the close frame.
    socket.on("data", () => socket.end());
  });

  const known = (answer) => (call) => {
    const found = mock.chats[call.params[0]];
    return found && answer(found, call);
  };
  mock.route("POST", "/api/session", () => ({
    status: 204,
    headers: { "set-cookie": `rt_session=${mock.session}; Path=/; HttpOnly; SameSite=Strict` },
  }));
  mock.route("GET", "/api/status", () => ({ body: { teams_signed_in: true, me: ME } }));
  mock.route("GET", "/api/sidebar", () => {
    const chats = Object.values(mock.chats).map(({ id, title, unread, at, messages, missed, row }) => ({
      id,
      title,
      kind: "oneOnOne",
      at: at || [...messages, ...missed].at(-1).at,
      preview: "hi",
      preview_sender: null,
      own_preview: false,
      unread,
      muted: false,
      members: [{ id: ANN.id, name: title }],
      picture: null,
      ...row,
    }));
    return { body: { sections: [{ id: "others", title: "Other chats", chats }] } };
  });
  mock.route("GET", /^\/api\/chats\/([^/]+)\/messages$/, known(({ messages }, { url }) => {
    const limit = Number(url.searchParams.get("limit"));
    const before = url.searchParams.get("before");
    const older = before ? messages.filter((entry) => entry.at < before) : messages;
    return { body: { messages: older.slice(-limit), more: older.length > limit } };
  }));
  mock.route("POST", /^\/api\/chats\/([^/]+)\/messages$/, known(({ messages }, { body }) => {
    const sent = message(messages.length, { own: true, sender_id: ME.id, sender_name: ME.name, spans: text(body.text) });
    messages.push(sent);
    return { status: 201, body: { id: sent.id } };
  }));
  mock.route("POST", /^\/api\/chats\/([^/]+)\/sync$/, known(({ messages, missed }) => {
    messages.push(...missed.splice(0));
    return { body: { synced: true } };
  }));
  mock.route("POST", /^\/api\/chats\/([^/]+)\/read$/, known((read) => {
    read.unread = false;
    return { status: 204 };
  }));

  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  mock.url = `http://127.0.0.1:${server.address().port}`;
  return mock;
}
