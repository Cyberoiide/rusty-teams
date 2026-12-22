import { api, AuthError } from "./api.js";

const app = document.getElementById("app");

function show(...nodes) {
  app.replaceChildren(...nodes);
}

function text(tag, content) {
  const node = document.createElement(tag);
  node.textContent = content;
  return node;
}

// The token goes to the server once and is never kept here: the cookie is the session.
function tokenForm() {
  const form = document.createElement("form");
  const label = text("label", "Server token");
  const input = document.createElement("input");
  input.type = "password";
  input.name = "token";
  input.autocomplete = "current-password";
  input.required = true;
  label.append(input);
  const button = text("button", "Connect");
  button.type = "submit";
  const message = text("p", "");
  form.append(label, button, message);
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    button.disabled = true;
    try {
      await api("POST", "/api/session", { token: input.value });
      input.value = "";
      await load();
    } catch (error) {
      message.textContent = error instanceof AuthError ? "Wrong token." : "Could not connect.";
      button.disabled = false;
    }
  });
  return form;
}

async function load() {
  try {
    await api("GET", "/api/status");
    show(text("h1", "Rusty Teams"));
  } catch (error) {
    if (error instanceof AuthError) {
      show(text("h1", "Rusty Teams"), tokenForm());
    } else {
      show(text("h1", "Rusty Teams"), text("p", "Could not load."));
    }
  }
}

load();
