// The full-screen picture viewer (the desktop's lightbox.rs and image_viewer.rs): the pictures of
// the open conversation in page order, arrows and keys, a swipe on a touch screen, a download
// link and "2 of 5". A modal dialog: Escape closes it, and so does another page of the app.
import { el, icon } from "../../dom.js";
import { safeHref } from "../../spans.js";
import { linkTo, on } from "./card.js";

const EDGE = 2048;
const SWIPE_PX = 50;

const pictures = (root) =>
  [...root.querySelectorAll("img.inline-image")].filter((node) => !node.closest(".message-content-video"));

function button(glyph, label, className) {
  const node = el("button", `message-content-viewer-button ${className}`, icon(glyph, 20));
  node.type = "button";
  node.title = label;
  node.setAttribute("aria-label", label);
  return node;
}

export function openViewer(image) {
  const nodes = pictures(image.closest(".timeline, [data-gallery]") || document);
  const gallery = nodes.map((node) => ({ src: node.getAttribute("src"), alt: node.alt }));
  if (gallery.length === 0) return;
  let index = Math.max(0, nodes.indexOf(image));
  const picture = el("img", "message-content-viewer-picture");
  const counter = el("span", "message-content-viewer-counter");
  const download = linkTo("", "message-content-viewer-button", icon("download", 20));
  download.download = "";
  download.title = "Download";
  download.setAttribute("aria-label", "Download");
  const close = button("close", "Close (Esc)", "message-content-viewer-close");
  const previous = button("chevron_left", "Previous", "message-content-viewer-previous");
  const next = button("chevron_right", "Next", "message-content-viewer-next");
  const stage = el("div", "message-content-viewer-stage", picture);
  const bar = el("div", "message-content-viewer-bar", counter, download, close);
  const dialog = el("dialog", "message-content-viewer", stage, bar, previous, next);
  dialog.setAttribute("aria-label", "Image viewer");

  function show(to) {
    index = Math.min(Math.max(to, 0), gallery.length - 1);
    const { src, alt } = gallery[index];
    picture.src = `${src}${src.includes("?") ? "&" : "?"}edge=${EDGE}`;
    picture.alt = alt || "";
    const href = safeHref(new URL(src, location.href).href);
    if (href) download.href = href;
    counter.textContent = `${index + 1} of ${gallery.length}`;
    previous.hidden = index === 0;
    next.hidden = index === gallery.length - 1;
  }

  on(close, "click", () => dialog.close());
  on(previous, "click", () => show(index - 1));
  on(next, "click", () => show(index + 1));
  on(dialog, "keydown", (event) => {
    const step = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
    if (!step) return;
    event.preventDefault();
    show(index + step);
  });
  let start = null;
  let swiped = false;
  on(stage, "pointerdown", (event) => {
    start = event.clientX;
    swiped = false;
  });
  on(stage, "pointerup", (event) => {
    if (start === null) return;
    const moved = event.clientX - start;
    start = null;
    if (Math.abs(moved) < SWIPE_PX) return;
    swiped = true;
    show(index + (moved < 0 ? 1 : -1));
  });
  on(stage, "pointercancel", () => (start = null));
  // A tap beside the picture closes, as on the desktop; the end of a swipe does not.
  on(stage, "click", (event) => {
    if (event.target === stage && !swiped) dialog.close();
  });
  on(dialog, "close", () => dialog.remove());
  show(index);
  document.body.append(dialog);
  dialog.showModal();
  close.focus();
}
