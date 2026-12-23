// The composer feature: attachments, @mentions, the fun picker, formatting, scheduled send, slash
// commands and Copilot rewrite, each in a file beside this one. This one adds the "+" menu (desktop
// composer/plus_menu.rs). On a phone the row keeps only the text, "+" and send: the other buttons
// move into that menu.
import { composerButtons, composerParts, guard, shown } from "../../registry.js";
import { menu } from "../../ui.js";
import "./attachments.js";
import "./format.js";
import "./fun.js";
import "./mentions.js";
import "./rewrite.js";
import { openSchedule } from "./schedule.js";
import { PHONE, buttonOf, inChat } from "./shared.js";
import "./slash.js";

composerButtons.push({
  id: "plus",
  order: 150,
  label: "Actions and apps",
  icon: "add",
  visible: inChat,
  run(composer, button) {
    const moved = PHONE.matches
      ? shown(composerButtons, composer)
          .filter((entry) => entry.id !== "plus" && !buttonOf(composer, entry.id)?.hidden)
          .map((entry) => ({ label: entry.label, // A menu masks its icons: a colour logo becomes one blot, so it gets a plain glyph.
          icon: String(entry.icon).endsWith("_color") ? "edit_note" : entry.icon, run: () => guard(() => entry.run(composer, button)) }))
      : [];
    menu(button, [...moved, ...(moved.length > 0 ? [null] : []), { label: "Schedule message", icon: "schedule_send", run: () => openSchedule(composer) }]);
  },
});

// Marks the box whose buttons fold into "+" on a phone (composer.css).
composerParts.push({
  id: "plus",
  place: "below",
  visible: inChat,
  create(composer) {
    composer.element.classList.add("composer-folds");
    return null;
  },
});
