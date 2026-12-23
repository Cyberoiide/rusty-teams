// The chat list feature: its menus, dialogs, search, quick views, presence and own status. The list
// itself is ../../sidebar.js. See ../../README.md for what a feature can add to the page.
import { handlers, shortcuts } from "../../registry.js";
import "./menu.js";
import "./presence.js";
import "./quick.js";
import { openSearch } from "./search.js";
import { guarded } from "./shared.js";
import "./status.js";

handlers.openSearch = guarded(openSearch);
shortcuts.push({ id: "search", keys: "mod+k", label: "Search", run: guarded(openSearch) });
