// See ../../README.md for what a feature can add to the page.
// The user's own emoji, as teams-lite has them: drawn in messages and reactions, typed with `:`,
// picked in the emoji picker, kept in Settings, and taken from a message ("Add to my emoji").
import { api, sendId } from "../../api.js";
import { el } from "../../dom.js";
import {
  app,
  composerHooks,
  messageActions,
  messageParts,
  reactionRenderers,
  settings,
  spanRenderers,
} from "../../registry.js";
import { dialog, toast } from "../../ui.js";
import { NAME, art, find, load, nameAllowed, nameField, onChange, pack, refusal, reload } from "./pack.js";
import { settingsSection } from "./settings.js";
import { typeahead } from "./typeahead.js";

const encode = encodeURIComponent;

const isCustom = (reaction) => Boolean(reaction.custom) || String(reaction.emoji || "").startsWith("tlcustom-");
const nameOf = (reaction) => (NAME.test(reaction.label || "") ? reaction.label : "");

// The AMS address of the art the server proxies at `/api/custom-emoji/remote?u=…`.
function remoteUrl(src) {
  try {
    return new URL(src, location.origin).searchParams.get("u") || "";
  } catch {
    return "";
  }
}

function* emojiSpans(spans) {
  for (const span of spans || []) {
    if (!span) continue;
    if (span.t === "emoji") yield span;
    for (const children of [span.c, ...(span.items || []), ...(span.rows || []).flat()]) {
      if (Array.isArray(children)) yield* emojiSpans(children);
    }
  }
}

// The first emoji of a message that the pack has not got: `{ name, url, art }`, the name may be "".
function takeable(message) {
  const found = [
    ...[...emojiSpans(message.spans)].map((span) => ({ name: span.name || "", url: span.src, art: span.art })),
    ...(message.reactions || []).filter(isCustom).map((reaction) => ({
      name: nameOf(reaction),
      url: remoteUrl(reaction.art),
      art: reaction.art,
    })),
  ];
  return found.find((one) => typeof one.art === "string" && one.url && !(one.name && find(one.name)));
}

spanRenderers.push({
  id: "emoji",
  draw: (span) => art(span.art, span.name || "", "custom-emoji-inline"),
});

messageParts.push({
  id: "custom-emoji-jumbo",
  place: "top",
  draw(message, ctx, bubble) {
    if (message.jumbo) bubble.classList.add("custom-emoji-jumbo");
    return null;
  },
});

reactionRenderers.push({
  id: "custom-emoji",
  matches: isCustom,
  draw: (reaction) => art(reaction.art, nameOf(reaction), "custom-emoji-reaction"),
  async toggle(message, reaction, ctx) {
    const path = `/api/chats/${encode(ctx.chatId)}/messages/${encode(message.id)}/custom-reactions`;
    try {
      if (reaction.mine) await api("DELETE", path, { key: reaction.emoji });
      else await api("PUT", path, { key: reaction.emoji, id: sendId() });
      ctx.refresh();
    } catch (error) {
      app.failed(error);
    }
  },
});

composerHooks.push(typeahead);

settings.push({
  id: "custom-emoji",
  title: "Custom emoji",
  create() {
    try {
      return settingsSection();
    } catch (error) {
      app.failed(error);
      return el("p", "custom-emoji-empty", "Custom emoji cannot be shown.");
    }
  },
});

function addFromMessage(message) {
  const found = takeable(message);
  if (!found) return;
  const { input, problem } = nameField(found.name.toLowerCase());
  const picture = art(found.art, found.name, "custom-emoji-preview");
  dialog({
    title: "Add to my emoji",
    small: true,
    body: el("div", "custom-emoji-form", el("div", "custom-emoji-preview-box", picture), input, problem),
    actions: [
      { label: "Cancel" },
      {
        label: "Add",
        primary: true,
        async run() {
          const name = input.value.trim();
          if (!nameAllowed(name, problem)) return false;
          try {
            await api("POST", "/api/custom-emoji", { name, url: found.url });
          } catch (error) {
            return refusal(error, problem);
          }
          await reload();
          toast(`:${name}: is in your emoji.`);
        },
      },
    ],
  });
  input.focus();
}

// "Add to my emoji" shows by the names of the pack: rows drawn before it came may be wrong.
let names = "";
onChange(() => {
  const now = pack().map((row) => row.name).join(" ");
  if (now === names) return;
  names = now;
  if (app.conversation?.current()) app.conversation.redraw();
});

messageActions.push({
  id: "custom-emoji-add",
  order: 60,
  label: "Add to my emoji",
  icon: "add",
  visible(message) {
    try {
      if (message.deleted) return false;
      load();
      return Boolean(takeable(message));
    } catch (error) {
      console.warn(error);
      return false;
    }
  },
  run(message) {
    try {
      addFromMessage(message);
    } catch (error) {
      app.failed(error);
    }
  },
});
