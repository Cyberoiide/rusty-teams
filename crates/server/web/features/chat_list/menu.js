// The menu of a chat (views/chat_menu.rs), the header's "View and add participants", and the
// sections the user made (views/section_dialog.rs). Leave and Delete section ask first.
import { api } from "../../api.js";
import { el } from "../../dom.js";
import { app, chatMenu, headerActions } from "../../registry.js";
import { confirm, dialog, menu, toast } from "../../ui.js";
import { openMembers } from "./members.js";
import { chatPath, enc, folders, guarded, isGroup, postOnce, sectionOf, textInput, write } from "./shared.js";

const inFolder = (chat) => {
  const section = sectionOf(chat.id);
  return section && (section.kind === "folder" || section.kind === "favorites") ? section : null;
};

async function change(chat, label, body) {
  if (await write(label, "PATCH", chatPath(chat), body)) app.refreshList();
}

// A dialog with one name to type: `save(name)` runs on its button, and gives `false` to keep the
// dialog, with what it says in `note`.
function nameDialog({ title, action, placeholder, value = "", note = null, save }) {
  const input = textInput(placeholder, value);
  const { buttons } = dialog({
    title,
    small: true,
    body: el("div", null, input, note),
    actions: [
      { label: "Cancel" },
      {
        label: action,
        primary: true,
        disabled: !value.trim(),
        async run() {
          const saved = await save(input.value.trim());
          app.refreshList();
          return saved;
        },
      },
    ],
  });
  input.addEventListener("input", () => (buttons[1].disabled = !input.value.trim()));
  input.focus();
  input.select();
}

// Only makes the section, as the desktop app does: the chat stays where it is.
function newSection() {
  const sender = postOnce(
    "The section may have been created. If it is not there, close this and start again.",
    "The section may have been created. Check the chat list before you make it again.",
  );
  nameDialog({
    title: "New section",
    action: "Create",
    placeholder: "Section name",
    note: sender.note,
    save: async (name) => !sender.busy && (await sender.post("/api/folders", { name })) !== null,
  });
}

function moveMenu(chat, anchor) {
  const current = sectionOf(chat.id);
  const items = folders()
    .filter((section) => section.id !== current?.id)
    .map((section) => ({
      label: section.title,
      icon: section.kind === "favorites" ? "star" : "folder",
      run: async () => {
        const path = `/api/folders/${enc(section.id)}/chats/${enc(chat.id)}`;
        if (await write("Move to section", "PUT", path)) app.refreshList();
      },
    }));
  if (items.length > 0) items.push(null);
  items.push({ label: "New section", icon: "add", run: newSection });
  menu(anchor, items);
}

async function hide(chat) {
  if (!(await write("Hide", "PATCH", chatPath(chat), { hidden: true }))) return;
  // Left open, it would be fetched again and come back.
  if (app.conversation.current() === chat.id) location.hash = "#/";
  app.refreshList();
  toast(`"${chat.title}" hidden`, { label: "Undo", run: () => change(chat, "Undo", { hidden: false }) });
}

// chat_menu.rs leave_description: `member_count` counts the user too.
function leaveText(count) {
  const after = "You can only come back if someone adds you.";
  if (count <= 1) return `The other members see that you left. ${after}`;
  if (count === 2) return `The other member sees that you left. ${after}`;
  return `The ${count - 1} other members see that you left. ${after}`;
}

async function leave(chat) {
  const yes = await confirm({
    title: `Leave "${chat.title}"?`,
    text: leaveText(chat.member_count || 0),
    action: "Leave",
    danger: true,
  });
  if (!yes || !(await write("Leave chat", "DELETE", chatPath(chat)))) return;
  if (app.conversation.current() === chat.id) location.hash = "#/";
  app.refreshList();
}

function rename(chat) {
  nameDialog({
    title: "Rename group chat",
    action: "Save",
    placeholder: "Type a group name",
    value: chat.title || "",
    save: (name) => api("PATCH", chatPath(chat), { name }),
  });
}

// After the entries of other features (100), as the desktop menu ends with these.
chatMenu.push(
  {
    id: "chat-list-mute",
    order: 110,
    label: (chat) => (chat.muted ? "Unmute" : "Mute"),
    icon: (chat) => (chat.muted ? "notifications" : "notifications_off"),
    run: guarded((chat) => change(chat, chat.muted ? "Unmute" : "Mute", { muted: !chat.muted })),
  },
  { id: "chat-list-move", order: 120, label: "Move to section", icon: "folder", run: guarded(moveMenu) },
  {
    id: "chat-list-unfile",
    order: 121,
    label: "Remove from section",
    icon: "folder_delete",
    visible: guarded((chat) => inFolder(chat) !== null, false),
    run: guarded(async (chat) => {
      const path = `/api/folders/${enc(inFolder(chat).id)}/chats/${enc(chat.id)}`;
      if (await write("Remove from section", "DELETE", path)) app.refreshList();
    }),
  },
  { id: "chat-list-rename", order: 130, label: "Rename group chat", icon: "edit", visible: guarded(isGroup, false), run: guarded(rename) },
  {
    id: "chat-list-members",
    order: 131,
    label: "View and add participants",
    icon: "group",
    visible: guarded(isGroup, false),
    run: guarded(openMembers),
  },
  { id: "chat-list-hide", order: 140, label: "Hide", icon: "visibility_off", run: guarded(hide) },
  {
    id: "chat-list-leave",
    order: 150,
    label: "Leave chat...",
    icon: "logout",
    danger: true,
    visible: guarded(isGroup, false),
    run: guarded(leave),
  },
);

headerActions.push({
  id: "chat-list-members",
  label: "View and add participants",
  icon: "group",
  visible: guarded(isGroup, false),
  run: guarded(openMembers),
});

// The menu of a section the user made, by right click or long press on its header.
export function sectionMenu(section, anchor) {
  const path = `/api/folders/${enc(section.id)}`;
  menu(anchor, [
    {
      label: "Rename section",
      icon: "edit",
      run: () =>
        nameDialog({
          title: "Rename section",
          action: "Rename",
          placeholder: "Section name",
          value: section.title || "",
          save: (name) => api("PATCH", path, { name }),
        }),
    },
    null,
    {
      label: "Delete section",
      icon: "delete",
      danger: true,
      run: async () => {
        const yes = await confirm({
          title: `Delete section "${section.title}"?`,
          text: "Chats in it move back to Chats.",
          action: "Delete",
          danger: true,
        });
        if (yes && (await write("Delete section", "DELETE", path))) app.refreshList();
      },
    },
  ]);
}
