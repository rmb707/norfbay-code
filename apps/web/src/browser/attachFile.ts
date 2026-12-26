import { api } from "../api";
import { newItemId } from "../composer/draftItems";
import { addToDraft } from "../composer/useDraft";
import { keyed } from "../key";

/** Adds files of the computer that runs NB Code to the message. */
export async function attachFiles(draft: string, paths: string[]) {
  const { attachments = [] } = await api.attachPaths(paths);
  if (attachments.length < paths.length) throw new Error("it is no longer there");
  addToDraft(draft, {
    attachments: attachments.map(({ path, filename, mime_type, is_image, preview_url }) => ({ id: newItemId(), path, filename, mime_type, is_image, preview_url })),
  });
}

/** Where this device gets such a file. */
export const fileUrl = (path: string) => keyed(`/api/fs/raw?path=${encodeURIComponent(path)}`);
