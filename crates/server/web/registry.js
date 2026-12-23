// Where features add themselves to the page. Each slot is a list its feature pushes to while it
// loads: README.md has the shape of an entry, with an example of each. Every entry has an `id`, and
// may have an `order` (100 without one) and a `visible(...)` with the arguments of its other calls.

export const views = [];
export const rail = [];
export const accountMenu = [];
export const settings = [];
export const shortcuts = [];
export const live = [];

export const chatMenu = [];
export const sidebarSections = [];
export const faces = [];

export const headerActions = [];
export const headerTabs = [];
export const strips = [];

export const messageActions = [];
export const messageParts = [];
export const reactionRenderers = [];
export const spanRenderers = [];

export const composerButtons = [];
export const composerParts = [];
export const composerHooks = [];

// One function each, `null` until a feature brings it.
export const handlers = { openSearch: null, signIn: null, clock: null, date: null, firstDay: null };

// The running page, filled by app.js: README.md lists what it has.
export const app = {};

// What a feature's callback gives, or `fallback` when it throws: one feature must not break the
// page for the others.
export function guard(run, fallback = null) {
  try {
    return run();
  } catch (error) {
    if (app.failed) app.failed(error);
    else console.warn(error);
    return fallback;
  }
}

// The entries of a slot to draw now, in order.
export function shown(slot, ...args) {
  return slot
    .filter((entry) => !entry.visible || entry.visible(...args))
    .sort((a, b) => (a.order ?? 100) - (b.order ?? 100));
}
