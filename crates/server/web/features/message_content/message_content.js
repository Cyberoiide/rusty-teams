// What a message carries beside its body (src/web/features/message_content.rs): the subject, a
// forwarded message, files, Adaptive Cards, a link preview and video clips, and the picture
// viewer. The desktop draws them in attachments.rs, adaptive_card.rs, link_preview.rs and
// message_row.rs.
import { el, icon } from "../../dom.js";
import { messageParts } from "../../registry.js";
import { renderSpans, safeHref } from "../../spans.js";
import { listTime } from "../../time.js";
import { drawCard, linkTo, on, pictureSrc, teamsButton } from "./card.js";
import { openViewer } from "./viewer.js";

const KIB = 1024;
const PREVIEW_THUMB = 112;
// attachments.rs kind_style: the badge label and the words under the name.
const KINDS = {
  word: ["DOC", "Word document"],
  excel: ["XLS", "Excel spreadsheet"],
  powerpoint: ["PPT", "PowerPoint"],
  pdf: ["PDF", "PDF document"],
  image: ["IMG", "Image"],
  video: ["VID", "Video"],
  archive: ["ZIP", "Archive"],
  loop: ["", "Loop component"],
  other: ["", "File"],
};

// One node per `${chat id}/${message id}/${video id}`, outside the row: a playing video outlives a
// redraw. Let go when another chat opens.
const videos = new Map();
let videosOf = null;

// app_base::format::file_size_label.
function sizeLabel(bytes) {
  if (bytes < KIB) return `${bytes} B`;
  if (bytes < KIB * KIB) return `${Math.round(bytes / KIB)} KB`;
  return `${(bytes / (KIB * KIB)).toFixed(1)} MB`;
}

const httpsHref = (url) => {
  const href = safeHref(url);
  return href && href.startsWith("https:") ? href : null;
};

export function fileCard(file) {
  const kind = KINDS[file.kind] ? file.kind : "other";
  const [label, words] = KINDS[kind];
  const subtitle = typeof file.size === "number" ? `${words} · ${sizeLabel(file.size)}` : words;
  const badge = el("span", `message-content-file-badge message-content-kind-${kind}`, label || icon("draft", 16));
  const text = el(
    "span",
    "message-content-file-text",
    el("span", "message-content-file-name", file.name || ""),
    el("span", "message-content-file-size", subtitle),
  );
  const href = httpsHref(file.url);
  if (!href) return el("div", "message-content-file", badge, text);
  return linkTo(href, "message-content-file", badge, text, icon("open_in_new", 14));
}

function forwarded(forward) {
  const note = { loading: "Loading forwarded message", unavailable: "Original message not available" }[forward.state];
  return el(
    "div",
    "message-content-forward",
    el("div", "message-content-forward-label", icon("forward", 11), "Forwarded"),
    el(
      "div",
      "message-content-forward-quote",
      el(
        "div",
        "message-content-forward-who",
        el("span", "message-content-forward-name", forward.sender_name || ""),
        forward.at ? el("span", "message-content-forward-time", listTime(forward.at)) : null,
      ),
      note
        ? el("div", "message-content-forward-note", note)
        : el("div", "message-content-forward-body", renderSpans(forward.spans)),
    ),
  );
}

function linkPreview(preview) {
  const href = safeHref(preview.url);
  if (!href || href.startsWith("mailto:")) return null;
  const src = pictureSrc(preview.image);
  let thumb = null;
  if (src) {
    thumb = el("img", "message-content-preview-image");
    thumb.src = src;
    thumb.alt = "";
    thumb.loading = "lazy";
    if (preview.width > 0 && preview.height > 0) thumb.style.aspectRatio = `${preview.width} / ${preview.height}`;
    thumb.style.width = `${PREVIEW_THUMB}px`;
  }
  return linkTo(
    href,
    "message-content-preview",
    thumb,
    el(
      "span",
      "message-content-preview-text",
      preview.title ? el("span", "message-content-preview-title", preview.title) : null,
      preview.description ? el("span", "message-content-preview-description", preview.description) : null,
      el("span", "message-content-preview-domain", preview.domain || new URL(href).hostname),
    ),
  );
}

// The poster with a play button; a tap puts the player in its place.
function videoNode(poster, video, message, ctx) {
  const play = el("span", "message-content-play", icon("play_arrow", 18));
  const node = el("div", "message-content-video", poster, play);
  node.setAttribute("role", "button");
  node.setAttribute("aria-label", "Play");
  node.tabIndex = 0;
  const start = (event) => {
    if (node.querySelector("video") || typeof video.src !== "string" || !video.src.startsWith("/api/")) return;
    event.stopPropagation();
    const player = el("video", "message-content-player");
    player.controls = true;
    player.playsInline = true;
    player.preload = "metadata";
    player.style.width = poster.style.width;
    player.style.aspectRatio = poster.style.aspectRatio;
    on(player, "error", () => node.append(teamsButton(ctx.chatId, message.id)));
    player.src = video.src;
    node.removeAttribute("role");
    node.removeAttribute("aria-label");
    node.removeAttribute("tabindex");
    node.replaceChildren(player);
    player.play().catch(() => {});
  };
  on(node, "click", start);
  on(node, "keydown", (event) => {
    if (event.key === "Enter" || event.key === " ") start(event);
  });
  return node;
}

function placeVideos(message, ctx, bubble) {
  if (videosOf !== ctx.chatId) {
    videos.clear();
    videosOf = ctx.chatId;
  }
  const images = [...bubble.querySelectorAll("img.inline-image")];
  for (const video of message.videos || []) {
    const poster = typeof video.poster === "string" && images.find((image) => image.src.endsWith(video.poster));
    if (!poster) continue;
    const key = `${ctx.chatId}/${message.id}/${video.id}`;
    if (!videos.has(key)) videos.set(key, videoNode(poster.cloneNode(), video, message, ctx));
    poster.replaceWith(videos.get(key));
  }
  return null;
}

// One listener on the bubble also takes the pictures that parts drawn after this one add.
function wireViewer(message, ctx, bubble) {
  on(bubble, "click", (event) => {
    const image = event.target.closest && event.target.closest("img.inline-image");
    if (!image || image.closest(".message-content-video") || image.closest("a")) return;
    openViewer(image);
  });
  return null;
}

const list = (className, entries, draw) =>
  Array.isArray(entries) && entries.length > 0 ? el("div", className, ...entries.flatMap(draw)) : null;

messageParts.push(
  {
    id: "subject",
    place: "top",
    draw: (message) => (message.subject ? el("div", "message-content-subject", message.subject) : null),
  },
  { id: "forwarded", place: "bottom", order: 10, draw: (message) => list("message-content-forwards", message.forwarded, forwarded) },
  { id: "files", place: "bottom", order: 20, draw: (message) => list("message-content-files", message.files, fileCard) },
  {
    id: "cards",
    place: "bottom",
    order: 30,
    draw: (message, ctx) => list("message-content-cards", message.cards, (card, index) => drawCard(card, message, ctx, index)),
  },
  {
    id: "link_preview",
    place: "bottom",
    order: 40,
    draw: (message) => (message.link_preview ? linkPreview(message.link_preview) : null),
  },
  { id: "videos", place: "bottom", order: 50, draw: placeVideos },
  { id: "viewer", place: "bottom", order: 60, draw: wireViewer },
);
