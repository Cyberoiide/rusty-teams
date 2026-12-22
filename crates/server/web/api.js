// The server's JSON API. An SSO proxy may stand in front of it: once its login expires it answers
// every call itself, with a redirect to a login page or a 401 of its own, and only loading the
// page again gets through to the login.

export class AuthError extends Error {
  constructor() {
    super("sign in");
    this.name = "AuthError";
  }
}

// The proxy answered: the call never reached the server.
export class LoginExpired extends Error {
  constructor() {
    super("login expired");
    this.name = "LoginExpired";
  }
}

const RELOADED_KEY = "rt.login-reload";
// Two reloads for a lost login are at least this far apart, or they could go round in a circle.
const RELOAD_AGAIN_MS = 60000;
let reloading = false;
let stuck = false;
let onStuck = () => {};

// `callback(true)` when a reload did not bring the login back, `callback(false)` once it is back.
export function whenLoginStuck(callback) {
  onStuck = callback;
}

export function reload() {
  try {
    sessionStorage.setItem(RELOADED_KEY, String(Date.now()));
  } catch {
    // Private mode: `mayReload` says no.
  }
  location.reload();
}

function mayReload() {
  try {
    return Date.now() - Number(sessionStorage.getItem(RELOADED_KEY)) > RELOAD_AGAIN_MS;
  } catch {
    return false;
  }
}

function loginExpired() {
  if (reloading || stuck) return;
  if (mayReload()) {
    reloading = true;
    // After the callers had their turn: the composer keeps the text it was sending.
    setTimeout(reload, 0);
    return;
  }
  stuck = true;
  onStuck(true);
}

function loginWorks() {
  if (stuck) onStuck(false);
  stuck = false;
}

// Names a send: browsers repeat a request when its connection breaks, and the server then knows it.
// Not `crypto.randomUUID`, which plain http, as on the mesh address, does not have.
export function sendId() {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

// JSON in, JSON out; a Blob goes as its bytes. A 401 of the server means the session cookie is missing or wrong. Other
// failures carry `status`, and the server's own `code` when it is the server that answered.
export async function api(method, path, body) {
  const init = { method, credentials: "same-origin", redirect: "manual", headers: {} };
  if (body instanceof Blob) {
    init.headers["content-type"] = "application/octet-stream";
    init.body = body;
  } else if (body !== undefined) {
    init.headers["content-type"] = "application/json";
    init.body = JSON.stringify(body);
  } else if (method !== "GET") {
    init.headers["content-type"] = "application/json";
  }
  const response = await fetch(path, init);
  let code = null;
  if (!response.ok && response.type !== "opaqueredirect") {
    const answer = await response.json().catch(() => null);
    if (answer && typeof answer.error === "string") code = answer.error;
  }
  if (response.type === "opaqueredirect" || (response.status === 401 && code !== "sign in")) {
    loginExpired();
    throw new LoginExpired();
  }
  if (response.ok || code !== null) loginWorks();
  if (response.status === 401) throw new AuthError();
  if (!response.ok) {
    const error = new Error(`${method} ${path}: ${response.status}`);
    error.status = response.status;
    error.code = code;
    throw error;
  }
  return response.status === 204 ? null : response.json();
}
