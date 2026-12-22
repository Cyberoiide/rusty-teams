export class AuthError extends Error {
  constructor() {
    super("sign in");
    this.name = "AuthError";
  }
}

// JSON in, JSON out. 401 means the session cookie is missing or wrong.
export async function api(method, path, body) {
  const init = { method, credentials: "same-origin", headers: {} };
  if (body !== undefined) {
    init.headers["content-type"] = "application/json";
    init.body = JSON.stringify(body);
  } else if (method !== "GET") {
    init.headers["content-type"] = "application/json";
  }
  const response = await fetch(path, init);
  if (response.status === 401) throw new AuthError();
  if (!response.ok) {
    const error = new Error(`${method} ${path}: ${response.status}`);
    error.status = response.status;
    throw error;
  }
  return response.status === 204 ? null : response.json();
}
