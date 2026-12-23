// Write with Copilot (desktop composer/rewrite.rs): Rewrite, Proofread, the six adjustments and a
// prompt of one's own. The proposal shows in a dialog; only "Replace" puts it in the box. Without a
// Copilot licence the server refuses, and the button goes until the page loads again.
import { api } from "../../api.js";
import { el } from "../../dom.js";
import { app, composerButtons } from "../../registry.js";
import { dialog, menu, toast } from "../../ui.js";
import { chatPath, fill, inChat, replaceAll } from "./shared.js";

const NAME = "Copilot";
const ADJUSTMENTS = [
  ["concise", "Concise"],
  ["longer", "Longer"],
  ["casual", "Casual"],
  ["professional", "Professional"],
  ["confident", "Confident"],
  ["enthusiastic", "Enthusiastic"],
];

// Set once the server said there is no licence: every box hides the button.
let refused = false;

function turnOff() {
  if (refused) return;
  refused = true;
  toast("Write with Copilot needs a Microsoft Copilot licence.");
  for (const button of document.querySelectorAll('.composer-button[data-button="rewrite"]')) button.hidden = true;
}

function propose(composer, action, prompt) {
  const text = composer.input.value;
  if (text.trim() === "") return toast(fill("Type a message first, then let %{name} rewrite it.", { name: NAME }));
  const key = composer.key;
  const proposal = el("p", "composer-rewrite-text", fill("%{name} is writing ...", { name: NAME }));
  let answer = null;
  const { buttons, close } = dialog({
    title: "Write with Copilot",
    body: el("div", "composer-rewrite", proposal, el("p", "composer-rewrite-note", "AI-generated content may be incorrect")),
    actions: [
      { label: "Cancel" },
      {
        label: "Replace",
        primary: true,
        disabled: true,
        run() {
          // The chat or its text changed meanwhile: the proposal no longer fits.
          if (composer.key === key && answer !== null) replaceAll(composer, answer);
        },
      },
    ],
  });
  const body = { text, action };
  if (prompt) body.prompt = prompt;
  api("POST", chatPath(composer, "/rewrite"), body).then(
    (result) => {
      answer = result.text;
      proposal.textContent = answer;
      buttons[1].disabled = false;
    },
    (error) => {
      if (error.code === "copilot off") {
        close();
        return turnOff();
      }
      proposal.textContent = fill("%{name} could not rewrite this:", { name: NAME });
      app.failed(error);
    },
  );
}

function custom(composer) {
  const input = el("textarea", "composer-rewrite-prompt");
  input.rows = 3;
  input.placeholder = "Describe how to adjust it, e.g. make it sound friendlier";
  input.setAttribute("aria-label", "Customised");
  let prompt = "";
  dialog({
    title: "Customised",
    small: true,
    body: input,
    actions: [
      {
        label: "Rewrite",
        primary: true,
        run() {
          prompt = input.value.trim();
          if (!prompt) return false;
        },
      },
    ],
    onClose: () => prompt && propose(composer, "custom", prompt),
  });
  input.focus();
}

composerButtons.push({
  id: "rewrite",
  order: 140,
  label: "Write with Copilot",
  icon: "copilot_color",
  // A box made after the refusal starts without it.
  visible: (composer) => inChat(composer) && !refused,
  run(composer, button) {
    if (refused) return;
    menu(button, [
      { label: "Rewrite", icon: "auto_fix_high", run: () => propose(composer, "rewrite") },
      { label: "Proofread", icon: "spellcheck", run: () => propose(composer, "proofread") },
      null,
      { node: el("div", "composer-menu-heading", "Adjust") },
      ...ADJUSTMENTS.map(([action, label]) => ({ label, run: () => propose(composer, action) })),
      null,
      { label: "Customised", icon: "edit", run: () => custom(composer) },
    ]);
  },
});

