// The chat list feature: its menus, dialogs, search, quick views, presence and own status. The list
// itself is ../../sidebar.js. See ../../README.md for what a feature can add to the page.
import { rekey } from "../../composer.js";
import { chatHref } from "../../dom.js";
import { app, handlers, live, shortcuts } from "../../registry.js";
import "./menu.js";
import "./presence.js";
import "./quick.js";
import { openSearch } from "./search.js";
import { guarded } from "./shared.js";
import "./status.js";

handlers.openSearch = guarded(openSearch);
shortcuts.push({ id: "search", keys: "mod+k", label: "Search", run: guarded(openSearch) });
// Teams made a new 1:1 under another id than the one it was opened with (CoreEvent::ChatRekeyed).
live.push({
  id: "rekeyed",
  type: "rekeyed",
  handle: ({ data }) => {
    // First, so a send still under way files its answer under the new id.
    rekey(data.from, data.to);
    if (app.conversation.current() === data.from) location.replace(chatHref(data.to));
  },
});
