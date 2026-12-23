// What sits beside a chat (src/web/features/chat_side.rs): the Shared and Recap tabs, the pinned
// banner, the details panel with people and their cards, and Copilot. See ../../README.md for the
// slots. Nothing here marks a chat read or writes without a tap.
import { guard, headerActions, headerTabs, live, strips } from "../../registry.js";
import { copilotChat, copilotOff, KIND as COPILOT, openCopilot } from "./copilot.js";
import { detailsListed, detailsPinsChanged, KIND as DETAILS, openDetails } from "./details.js";
import { closePanel, panelAction, panelChat } from "./panel.js";
import { pinStrip } from "./pins.js";
import { isMeeting, recapTab } from "./recap.js";
import { guarded } from "./shared.js";
import { sharedTab, tabProblem } from "./shared_tab.js";

let strip = null;

// Runs after every chat change and list refresh: what belongs to another chat goes.
function chatShown(chatId) {
  if (panelChat() !== null && panelChat() !== chatId) closePanel();
  copilotChat(chatId);
  detailsListed();
}

headerTabs.push(
  {
    id: "chat-side-shared",
    order: 110,
    label: "Shared",
    create: (chat) => guard(() => sharedTab(chat), null) || tabProblem(),
  },
  {
    id: "chat-side-recap",
    order: 120,
    label: "Recap",
    visible: guarded(isMeeting, false),
    create: (chat) => guard(() => recapTab(chat), null) || tabProblem(),
  },
);

headerActions.push(
  panelAction({
    id: "chat-side-copilot",
    kind: COPILOT,
    order: 190,
    // The logo is in colour; a header button draws its glyph as a mask, which would be a blot.
    glyph: "smart_toy",
    openLabel: "Open Copilot",
    closeLabel: "Close Copilot",
    visible: () => !copilotOff(),
    open: openCopilot,
  }),
  panelAction({
    id: "chat-side-details",
    kind: DETAILS,
    order: 200,
    glyph: "info",
    openLabel: "Open chat details",
    closeLabel: "Close chat details",
    open: openDetails,
  }),
);

strips.push({
  id: "chat-side-pins",
  place: "top",
  create: () =>
    guard(() => (strip = pinStrip(chatShown)), null) || { element: document.createElement("div"), setChat() {} },
});

const pinsChanged = (chat) => {
  if (strip) strip.changed(chat);
  detailsPinsChanged(chat);
};

live.push(
  { id: "chat-side-pins", type: "pins", handle: ({ data }) => typeof data?.chat === "string" && pinsChanged(data.chat) },
  { id: "chat-side-connected", type: "connected", handle: () => strip && strip.changed(null) },
  { id: "chat-side-resync", type: "resync", handle: () => pinsChanged(null) },
);
