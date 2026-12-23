// An Adaptive Card from the server's card JSON (src/web/features/message_content.rs), drawn as
// the desktop's adaptive_card.rs and card_*.rs. What outlives a redraw of the row, the items a
// toggle showed and the open show cards, is kept here by message id and card index.
import { api } from "../../api.js";
import { el, icon } from "../../dom.js";
import { app, guard } from "../../registry.js";
import { renderSpans, safeHref } from "../../spans.js";

const encode = encodeURIComponent;
const TEAMS_HOSTS = new Set(["teams.microsoft.com", "teams.cloud.microsoft"]);
const NAMED_IMAGE = { small: 40, medium: 80, large: 160 };
const SPACING = { none: 0, small: 4, default: 8, medium: 12, large: 16, padding: 16, extraLarge: 24 };
const ALIGN = { left: "flex-start", center: "center", right: "flex-end" };
const ALIGN_V = { top: "flex-start", center: "center", bottom: "flex-end" };
const COLORS = new Set(["accent", "good", "warning", "attention"]);
const NOT_SUPPORTED = "Not supported in this app";
const OPEN_IN_TEAMS = "Open in Teams";

// `${message id}/${card index}`: { visible: Map(item id, shown), open: Map(actions path, index) }
const states = new Map();

// A listener whose throw reaches `app.failed`, not the page.
export function on(node, type, run) {
  node.addEventListener(type, (event) => guard(() => run(event)));
}

// Only pictures the server proxied, or inline ones.
export const pictureSrc = (src) =>
  typeof src === "string" && (src.startsWith("/api/") || src.startsWith("data:image/")) ? src : null;

export function linkTo(href, className, ...children) {
  const node = el("a", className, ...children);
  node.href = href;
  node.target = "_blank";
  node.rel = "noopener noreferrer";
  return node;
}

// The message in Teams, in a new tab. The tab opens at the tap: a phone blocks one opened later.
export async function openInTeams(chatId, messageId) {
  const tab = window.open("", "_blank");
  try {
    const { url } = await api("GET", `/api/chats/${encode(chatId)}/messages/${encode(messageId)}/link`);
    const href = safeHref(url);
    const parsed = href && new URL(href);
    if (!parsed || parsed.protocol !== "https:" || !TEAMS_HOSTS.has(parsed.hostname)) throw new Error("not a Teams link");
    if (!tab) return void window.open(href, "_blank", "noopener,noreferrer");
    tab.opener = null;
    tab.location.href = href;
  } catch (error) {
    if (tab) tab.close();
    app.failed(error);
  }
}

export function teamsButton(chatId, messageId) {
  const node = el("button", "message-content-teams-link", icon("open_in_new", 14), OPEN_IN_TEAMS);
  node.type = "button";
  on(node, "click", (event) => {
    event.stopPropagation();
    openInTeams(chatId, messageId);
  });
  return node;
}

// The first `visible` of every item id, nested cards included; a toggle's targets are not items.
function initialVisible(value, found) {
  if (Array.isArray(value)) {
    for (const entry of value) initialVisible(entry, found);
  } else if (value && typeof value === "object") {
    if (typeof value.id === "string" && typeof value.visible === "boolean" && !found.has(value.id)) {
      found.set(value.id, value.visible);
    }
    for (const [key, entry] of Object.entries(value)) if (key !== "targets") initialVisible(entry, found);
  }
  return found;
}

const classed = (base, value) => `${base}-${String(value || "default").toLowerCase()}`;

function tint(node, style) {
  if (style && style !== "default") node.classList.add("message-content-tint", classed("message-content-tint", style));
  return node;
}

function textBlock(item) {
  const color = COLORS.has(item.color) ? item.color : item.subtle ? "muted" : "default";
  const node = el(
    "div",
    `message-content-text ${classed("message-content-size", item.size)} ${classed("message-content-color", color)}`,
    renderSpans(item.spans),
  );
  if (item.bold) node.classList.add("message-content-bold");
  if (item.monospace) node.classList.add("message-content-mono");
  if (item.align) node.style.textAlign = item.align;
  if (item.wrap === false) node.classList.add("message-content-nowrap");
  else if (item.max_lines > 0) {
    node.classList.add("message-content-clamp");
    node.style.webkitLineClamp = String(item.max_lines);
  }
  return node;
}

// A tap on a picture, column or container: a link, or a toggle.
function selectable(node, action, draw) {
  if (!action) return node;
  const href = action.kind === "open" && safeHref(action.url);
  if (href) return linkTo(href, "message-content-select", node);
  if (action.kind === "toggle") {
    node.classList.add("message-content-clickable");
    on(node, "click", () => toggle(action, draw));
  }
  return node;
}

function picture(image, draw) {
  const src = pictureSrc(image.src);
  const width = image.width || NAMED_IMAGE[image.size] || null;
  const height = image.height || (image.person ? width : null);
  let node;
  if (src) {
    node = el("img", "message-content-image");
    node.src = src;
    node.alt = image.alt || "";
    node.loading = "lazy";
  } else if (width || height) {
    // A picture the page may not load: an empty box of its size.
    node = el("div", "message-content-image message-content-blank");
    node.setAttribute("aria-label", image.alt || "");
  } else {
    return null;
  }
  if (image.size === "stretch") node.style.width = "100%";
  else if (width) node.style.width = `${width}px`;
  if (height) node.style.height = `${height}px`;
  if (!src && !height && width) node.style.height = `${width}px`;
  if (image.person) node.classList.add("message-content-person");
  const line = el("div", "message-content-image-line", selectable(node, image.action, draw));
  if (image.align) line.style.justifyContent = ALIGN[image.align] || "";
  return line;
}

function columnFlex(width) {
  if (width === "auto") return "0 1 auto";
  if (width && width.px > 0) return `0 0 ${width.px}px`;
  if (width && width.weight > 0) return `${width.weight} 1 0`;
  return "1 1 0";
}

function columns(item, draw, path) {
  const row = tint(el("div", "message-content-columns"), item.style);
  (item.columns || []).forEach((column, index) => {
    const cell = tint(items(column.items, draw, `${path}.${index}`), column.style);
    cell.style.justifyContent = ALIGN_V[column.align_v] || "";
    const node = selectable(cell, column.action, draw);
    node.classList.add("message-content-column");
    node.style.flex = columnFlex(column.width);
    row.append(node);
  });
  return row;
}

function container(item, draw, path) {
  const node = tint(items(item.items, draw, path), item.style);
  node.style.justifyContent = ALIGN_V[item.align_v] || "";
  return selectable(node, item.action, draw);
}

function facts(item) {
  return el(
    "div",
    "message-content-facts",
    ...(item.facts || []).flatMap((fact) => [
      el("div", "message-content-fact-title", fact.title || ""),
      el("div", "message-content-fact-value", renderSpans(fact.spans)),
    ]),
  );
}

function table(item, draw, path) {
  const node = el("table", item.grid ? "message-content-table message-content-grid" : "message-content-table");
  const weights = (item.columns || []).map(({ width }) => (width && width.weight > 0 ? width.weight : 0));
  const total = weights.reduce((sum, weight) => sum + weight, 0);
  const widths = el("colgroup");
  (item.columns || []).forEach(({ width }, index) => {
    const col = el("col");
    if (width && width.px > 0) col.style.width = `${width.px}px`;
    else if (weights[index] > 0) col.style.width = `${(weights[index] / total) * 100}%`;
    widths.append(col);
  });
  const body = el("tbody");
  (item.rows || []).forEach((row, rowIndex) => {
    const line = tint(el("tr"), row.style);
    (row.cells || []).forEach((cell, cellIndex) => {
      const tag = item.header && rowIndex === 0 ? "th" : "td";
      line.append(tint(el(tag, null, items(cell.items, draw, `${path}.${rowIndex}.${cellIndex}`)), cell.style));
    });
    body.append(line);
  });
  node.append(widths, body);
  return el("div", "message-content-table-frame", node);
}

// The body's code block of spans.js, numbered from the card's first line.
function code(item) {
  const node = renderSpans([{ t: "codeblock", v: item.code || "", lang: item.language }]).firstChild;
  const numbers = node && node.querySelector && node.querySelector(".code-numbers");
  const start = Number.isInteger(item.start_line) ? item.start_line : 1;
  if (numbers) numbers.textContent = (item.code || "").split("\n").map((_, index) => index + start).join("\n");
  return node;
}

function badge(item) {
  const looks = [
    classed("message-content-badge", item.style),
    classed("message-content-badge", item.appearance || "filled"),
    classed("message-content-badge", item.shape || "circular"),
    classed("message-content-badge", item.size || "medium"),
  ];
  return el("div", "message-content-badge-line", el("span", `message-content-badge ${looks.join(" ")}`, item.text || ""));
}

function progress(item) {
  const fill = el("div", classed("message-content-progress-fill", COLORS.has(item.color) ? item.color : "default"));
  const track = el("div", "message-content-progress", fill);
  track.setAttribute("role", "progressbar");
  if (typeof item.value === "number") {
    const value = Math.min(Math.max(item.value, 0), 100);
    fill.style.width = `${value}%`;
    track.setAttribute("aria-valuenow", String(value));
  } else {
    track.classList.add("message-content-indeterminate");
  }
  if (item.label) track.setAttribute("aria-label", item.label);
  return el("div", "message-content-progress-line", item.label ? el("div", "message-content-progress-label", item.label) : null, track);
}

function media(item) {
  const src = pictureSrc(item.poster);
  const poster = src ? el("img", "message-content-media-poster") : null;
  if (poster) {
    poster.src = src;
    poster.alt = "";
  }
  const frame = el("div", "message-content-media", poster, el("span", "message-content-play", icon("play_arrow", 24)));
  const href = safeHref(item.url);
  return href ? linkTo(href, "message-content-select", frame) : frame;
}

function element(item, draw, path) {
  switch (item.type) {
    case "text":
      return textBlock(item);
    case "image":
      return picture(item, draw);
    case "images":
      return el("div", "message-content-images", ...(item.images || []).map((image) => picture(image, draw)).filter(Boolean));
    case "columns":
      return columns(item, draw, path);
    case "container":
      return container(item, draw, path);
    case "facts":
      return facts(item);
    case "table":
      return table(item, draw, path);
    case "code":
      return code(item);
    case "badge":
      return badge(item);
    case "progress":
      return progress(item);
    case "actions":
      return actionBlock(item.actions, draw, path);
    case "media":
      return media(item);
    case "fallback":
      return item.text ? el("div", "message-content-fallback", item.text) : null;
    default:
      return null;
  }
}

function items(list, draw, path) {
  const node = el("div", "message-content-items");
  let first = true;
  (list || []).forEach((item, index) => {
    if (!item || !(draw.state.visible.get(item.id) ?? item.visible !== false)) return;
    const drawn = element(item, draw, `${path}.${index}`);
    if (!drawn) return;
    const wrap = el("div", "message-content-item", drawn);
    if (!first) {
      wrap.style.marginTop = `${SPACING[item.spacing] ?? SPACING.default}px`;
      if (item.separator) wrap.classList.add("message-content-separator");
    }
    first = false;
    node.append(wrap);
  });
  return node;
}

function toggle(action, draw) {
  for (const target of action.targets || []) {
    const shown = draw.state.visible.get(target.id) ?? true;
    draw.state.visible.set(target.id, typeof target.visible === "boolean" ? target.visible : !shown);
  }
  draw.redraw();
}

function actionButton(action, index, draw, path) {
  const title = action.title || "";
  const href = action.kind === "open" && safeHref(action.url);
  if (href) {
    const link = linkTo(href, "message-content-action", title);
    if (action.tooltip) link.title = action.tooltip;
    return link;
  }
  const button = el("button", "message-content-action", title);
  button.type = "button";
  if (action.tooltip) button.title = action.tooltip;
  if (action.kind === "toggle") {
    on(button, "click", () => toggle(action, draw));
  } else if (action.kind === "show" && action.card) {
    const open = draw.state.open.get(path) === index;
    button.setAttribute("aria-expanded", String(open));
    on(button, "click", () => {
      if (open) draw.state.open.delete(path);
      else draw.state.open.set(path, index);
      draw.redraw();
    });
  } else {
    // Submit and Execute post to a bot as the user: only Teams does that.
    button.disabled = true;
    if (action.kind === "bot") draw.bot = true;
    button.title = action.tooltip || (action.kind === "bot" ? OPEN_IN_TEAMS : NOT_SUPPORTED);
  }
  return button;
}

// A row of actions, and under it the card of the open "show" action.
function actionBlock(actions, draw, path) {
  if (!actions || actions.length === 0) return null;
  const row = el("div", "message-content-actions", ...actions.map((action, index) => actionButton(action, index, draw, path)));
  const index = draw.state.open.get(path);
  const shown = index === undefined ? null : actions[index];
  if (!shown || shown.kind !== "show" || !shown.card) return row;
  const nested = el(
    "div",
    "message-content-show",
    items(shown.card.items, draw, `${path}/${index}`),
    actionBlock(shown.card.actions, draw, `${path}/${index}/a`),
  );
  return el("div", "message-content-action-block", row, nested);
}

// The card, and an "Open in Teams" under it when one of its actions only works there.
export function drawCard(card, message, ctx, index) {
  const key = `${message.id}/${index}`;
  if (!states.has(key)) states.set(key, { visible: initialVisible(card, new Map()), open: new Map() });
  const draw = { state: states.get(key), redraw: () => ctx.redraw(message.id), bot: false };
  const body = items(card.items, draw, "i");
  const actions = actionBlock(card.actions, draw, "a");
  if (actions) actions.classList.add("message-content-card-actions");
  const node = el("div", "message-content-card", body, actions);
  return draw.bot ? [node, teamsButton(ctx.chatId, message.id)] : [node];
}
