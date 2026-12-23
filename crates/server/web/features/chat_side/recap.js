// The Recap tab of a meeting chat (views/recap_tab.rs, call_transcript.rs): its occurrences, and of
// one the recording and the transcript, with a search that marks what it found. The list and one
// recap take turns. The transcript stays in this tab's memory only, and goes when the tab closes.
import { api } from "../../api.js";
import { el, icon } from "../../dom.js";
import { safeHref } from "../../spans.js";
import { clock, dayLabel } from "../../time.js";
import { linkTo } from "../message_content/card.js";
import { chatPath, enc, guarded, iconButton, loadInto, note } from "./shared.js";

const PROBLEMS = { none: "no transcript", "no access": "no access", failed: "Teams did not answer" };

export const isMeeting = (chat) => (chat?.kind || "").toLowerCase() === "meeting";

const pad = (number) => String(number).padStart(2, "0");

// Seconds as "15 min", "1 h 5 min".
export function durationLabel(seconds) {
  if (typeof seconds !== "number" || !(seconds >= 0)) return null;
  const minutes = Math.max(1, Math.round(seconds / 60));
  if (minutes < 60) return `${minutes} min`;
  return minutes % 60 ? `${Math.floor(minutes / 60)} h ${minutes % 60} min` : `${minutes / 60} h`;
}

// Seconds from the start as "mm:ss", or "h:mm:ss" past an hour.
export function offsetLabel(seconds) {
  const total = Math.max(0, Math.floor(Number(seconds) || 0));
  const [h, m, s] = [Math.floor(total / 3600), Math.floor(total / 60) % 60, total % 60];
  return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${pad(m)}:${pad(s)}`;
}

function whenLabel(iso) {
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? "" : `${dayLabel(date)} ${clock(date)}`;
}

// `text` with every `typed` (lower case) in a <mark>.
function marked(text, typed) {
  if (!typed) return [text];
  const parts = [];
  const lower = text.toLowerCase();
  let from = 0;
  for (let at = lower.indexOf(typed); at !== -1; at = lower.indexOf(typed, from)) {
    if (at > from) parts.push(text.slice(from, at));
    parts.push(el("mark", "chat-side-mark", text.slice(at, at + typed.length)));
    from = at + typed.length;
  }
  if (from < text.length) parts.push(text.slice(from));
  return parts;
}

function transcriptPart(recap) {
  if (!Array.isArray(recap.transcript)) {
    const reason = PROBLEMS[recap.transcript_problem] || PROBLEMS.none;
    return note(`Transcript not available: ${reason}`);
  }
  const lines = recap.transcript;
  const search = el("input", "chat-side-search");
  search.type = "search";
  search.placeholder = "Search transcript";
  search.setAttribute("aria-label", "Search transcript");
  const list = el("div", "chat-side-transcript");
  const draw = () => {
    const typed = search.value.trim().toLowerCase();
    const found = lines.filter(
      (line) =>
        !typed || `${line.text || ""}`.toLowerCase().includes(typed) || `${line.speaker || ""}`.toLowerCase().includes(typed),
    );
    if (found.length === 0) return list.replaceChildren(note(lines.length === 0 ? "No transcript lines." : "No lines match."));
    list.replaceChildren(
      ...found.map((line) =>
        el(
          "div",
          "chat-side-line",
          el(
            "div",
            "chat-side-line-head",
            el("span", "chat-side-line-speaker", ...marked(line.speaker || "Unknown", typed)),
            el("span", "chat-side-line-time", offsetLabel(line.start)),
          ),
          el("div", "chat-side-line-text", ...marked(line.text || "", typed)),
        ),
      ),
    );
  };
  search.addEventListener("input", guarded(draw));
  draw();
  return [search, list];
}

function recordingPart(recap) {
  const href = safeHref(recap.recording_url);
  const duration = durationLabel(recap.duration);
  const days = recap.expires_in_days;
  const link = href && href.startsWith("https:") ? linkTo(href, "chat-side-recording", icon("play_arrow", 18), "Open recording") : null;
  return [
    duration ? el("div", "chat-side-recap-fact", el("span", "chat-side-recap-key", "Duration"), duration) : null,
    recap.audio_only ? el("div", "chat-side-recap-fact", "Audio only") : null,
    link || note("Recording not available: no recording"),
    link && typeof days === "number" ? note(days === 1 ? "Expires in 1 day" : `Expires in ${days} days`) : null,
  ];
}

const section = (title, ...children) =>
  el("section", "chat-side-section", el("h3", "chat-side-section-title", title), ...children);

export function recapTab(chat) {
  let closed = false;
  const element = el("div", "chat-side-recap");
  const alive = () => !closed;
  let list = null;

  // Back shows the list drawn before: listing pages through the whole meeting chat.
  const back = () => element.replaceChildren(list);

  function showList() {
    list = el("div", "chat-side-recap-list");
    element.replaceChildren(list);
    loadInto(list, {
      load: () => api("GET", chatPath(chat.id, "/recaps")),
      draw: ({ recaps = [] } = {}) => {
        if (recaps.length === 0) return note("No recording or transcript for this meeting.");
        return recaps.map((recap) => {
          const row = el(
            "button",
            "chat-side-recap-row",
            el("span", "chat-side-link-badge", icon(recap.audio_only ? "mic" : "calendar_month", 16)),
            el(
              "span",
              "chat-side-link-text",
              el("span", "chat-side-recap-name", recap.name || chat.title || "Meeting"),
              el("span", "chat-side-meta", [whenLabel(recap.started_at), durationLabel(recap.duration)].filter(Boolean).join(" · ")),
            ),
            icon("chevron_right", 16),
          );
          row.type = "button";
          row.addEventListener("click", guarded(() => showRecap(recap)));
          return row;
        });
      },
      failed: (error) => (error.code === "no access" ? "You have no access to the recaps of this meeting." : "Could not load the recaps."),
      alive,
    });
  }

  function showRecap(listed) {
    const body = el("div", "chat-side-recap-body");
    const header = el(
      "header",
      "chat-side-recap-header",
      iconButton("arrow_back", "Back", "chat-side-recap-back", back),
      el(
        "div",
        "chat-side-link-text",
        el("span", "chat-side-recap-name", listed.name || chat.title || "Meeting"),
        el("span", "chat-side-meta", whenLabel(listed.started_at)),
      ),
    );
    element.replaceChildren(el("div", "chat-side-recap-open", header, body));
    loadInto(body, {
      loading: "Loading transcript ..",
      load: () => api("GET", `${chatPath(chat.id, "/recaps/")}${enc(listed.id)}`),
      draw: (recap) => [section("Recording", ...recordingPart(recap)), section("Transcript", ...[transcriptPart(recap)].flat())],
      failed: (error) => (error.code === "no access" ? "You have no access to this recap." : "Could not load the recap."),
      alive: () => alive() && element.contains(body),
    });
  }

  showList();
  return {
    element,
    close() {
      closed = true;
      list = null;
      element.replaceChildren();
    },
  };
}
