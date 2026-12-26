import { api, errorText } from "../api";
import type { SavedPrompt } from "../types";
import type { Draft } from "./drafts";
import { forgetPrompts } from "./mentions";
import { toMessage } from "./message";
import type { Notify } from "./useStash";

/** Keeps what is written in the message box as a prompt to use again, and deletes one. `onChanged` runs after either. */
export function useSavedPrompts({ notify, onChanged }: { notify: Notify; onChanged: () => void }) {
  const failed = (what: string) => (e: unknown) => notify(`Could not ${what}: ${errorText(e)}`, { tone: "danger" });
  const changed = () => {
    forgetPrompts();
    onChanged();
  };

  const remove = async ({ name, body }: SavedPrompt) => {
    await api.deletePrompt(name);
    changed();
    notify(`Deleted ${name}`, {
      actionLabel: "Undo",
      onAction: () => void api.savePrompt(body).then(changed, failed("bring it back")),
    });
  };

  const save = async (draft: Draft) => {
    const body = toMessage({ ...draft, attachments: [], quotes: [], comments: [], notes: [] });
    const { name } = await api.savePrompt(body);
    changed();
    notify(`Saved as ${name}. Find it with @ or /`, {
      actionLabel: "Undo",
      onAction: () => void api.deletePrompt(name).then(changed, failed("undo that")),
    });
  };

  return {
    save: (draft: Draft) => void save(draft).catch(failed("save it")),
    remove: (prompt: SavedPrompt) => void remove(prompt).catch(failed("delete it")),
  };
}
