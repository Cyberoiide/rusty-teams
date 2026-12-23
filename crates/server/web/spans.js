// A message body from the server's span JSON (crates/server/src/web/spans.rs), built with DOM
// calls only. Links keep only http(s) and mailto targets, checked again here.
import { el } from "./dom.js";
import { guard, spanRenderers } from "./registry.js";

const SAFE_PROTOCOLS = new Set(["http:", "https:", "mailto:"]);
const SMALL_SCALE = 9 / 14;
const LARGE_SCALE = 24 / 14;
const HEADING_SIZES = { 1: 18, 2: 16 };

export function safeHref(href) {
  try {
    const url = new URL(href);
    return SAFE_PROTOCOLS.has(url.protocol) ? url.href : null;
  } catch {
    return null;
  }
}

function children(node, spans) {
  node.append(renderSpans(spans));
  return node;
}

// shortcut: the id with a capital, not Teams' name from teams_core::code_language
// ("Javascript", not "JavaScript"); upgrade by sending the name in the span JSON.
function languageName(id) {
  if (!id || id === "plaintext") return "Plain text";
  return id[0].toUpperCase() + id.slice(1);
}

function codeBlock(span) {
  const code = span.v || "";
  const lines = code.split("\n");
  const numbers = el("pre", "code-numbers", lines.map((_, index) => index + 1).join("\n"));
  const text = el("pre", "code-lines", code);
  return el(
    "div",
    "codeblock",
    el("div", "code-head", languageName(span.lang)),
    el("div", "code-body", numbers, text),
  );
}

function list(span) {
  const node = el(span.ordered ? "ol" : "ul", "list");
  if (span.ordered && Number.isInteger(span.start) && span.start !== 1) node.start = span.start;
  for (const item of span.items || []) node.append(children(el("li"), item));
  return node;
}

function table(span) {
  const node = el("table", "table");
  const body = el("tbody");
  (span.rows || []).forEach((row, index) => {
    const header = index < (span.header_rows || 0);
    const line = el("tr");
    for (const cell of row) line.append(children(el(header ? "th" : "td"), cell));
    body.append(line);
  });
  node.append(body);
  return node;
}

function sized(span) {
  const node = el("span");
  if (span.size === "hidden") return null;
  if (span.size === "small") node.style.fontSize = `${SMALL_SCALE}em`;
  else if (span.size === "large") node.style.fontSize = `${LARGE_SCALE}em`;
  else if (typeof span.size === "number") node.style.fontSize = `${span.size}px`;
  return children(node, span.c);
}

function image(span) {
  // Only the page's own image route: anything else is not an image the server proxied.
  if (typeof span.src !== "string" || !span.src.startsWith("/api/")) return null;
  const node = el("img", "inline-image");
  node.alt = "";
  node.loading = "lazy";
  node.src = span.src;
  return node;
}

function render(span) {
  const custom = spanRenderers.find((entry) => entry.id === span.t);
  if (custom) return guard(() => custom.draw(span));
  switch (span.t) {
    case "text":
      return document.createTextNode(span.v || "");
    case "b":
      return children(el("strong"), span.c);
    case "i":
      return children(el("em"), span.c);
    case "s":
      return children(el("s"), span.c);
    case "u":
      return children(el("u"), span.c);
    case "sup":
      return children(el("sup"), span.c);
    case "sub":
      return children(el("sub"), span.c);
    case "quote":
      return children(el("div", "reply-quote"), span.c);
    case "blockquote":
      return children(el("div", "blockquote"), span.c);
    case "code":
      return el("code", "inline-code", span.v || "");
    case "codeblock":
      return codeBlock(span);
    case "link": {
      const href = safeHref(span.href);
      if (!href) return renderSpans(span.c);
      const node = children(el("a", "link"), span.c);
      node.href = href;
      node.target = "_blank";
      node.rel = "noopener noreferrer";
      return node;
    }
    case "mention": {
      const name = span.name || "";
      return el("span", "mention", name.startsWith("@") ? name : `@${name}`);
    }
    case "br":
      return el("br");
    case "hr":
      return el("div", "rule");
    case "h": {
      const node = children(el("div", "heading"), span.c);
      node.style.fontSize = `${HEADING_SIZES[span.level] || 14}px`;
      return node;
    }
    case "list":
      return list(span);
    case "table":
      return table(span);
    case "img":
      return image(span);
    case "emoji":
      // The emoji picture is on a Teams host the page may not load: its name stands in.
      return document.createTextNode(span.name || "");
    case "size":
      return sized(span);
    case "color":
      return renderSpans(span.c);
    default:
      return Array.isArray(span.c) ? renderSpans(span.c) : null;
  }
}

export function renderSpans(spans) {
  const fragment = document.createDocumentFragment();
  for (const span of spans || []) {
    const node = span && render(span);
    if (node) fragment.append(node);
  }
  return fragment;
}
