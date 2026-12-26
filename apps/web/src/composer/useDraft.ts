import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, errorText } from "../api";
import { setPageNotes, usePageNotes } from "../browser/pageNotes";
import { setComments, useComments } from "../review/comments";
import { isResumeNote, loadDraft, saveDraft, type ComposerAttachment, type Draft, type PastedSnippet } from "./drafts";
import { EMPTY_DRAFT, hasContent, joinDrafts } from "./message";
import { isPicture, readyPicture } from "./pictures";
import { KEYS } from "../shortcuts";

const FILES_AT_ONCE = 16;
const UPLOADS_AT_ONCE = 3;
const MAX_UPLOAD_MB = 20;
/** Larger pictures are made smaller first. Beyond this the browser may run out of memory. */
const MAX_PICTURE_MB = 120;

interface Box {
  key: string;
  change: (next: (draft: Draft) => Draft) => void;
  settle: (id: string, done: ComposerAttachment | null) => void;
}

/** The message box on screen, if there is one. */
let shown: Box | null = null;

/** Files still uploading and the draft each belongs to, so changing threads doesn't lose them. */
const uploads = new Map<string, { key: string; chip: ComposerAttachment }>();

/** Changes a draft, and the message box as well when that draft is on screen. */
export function changeDraft(key: string, next: (draft: Draft) => Draft): void {
  // Saved even when the box is on screen, because it may be about to give way to another one: a
  // thread whose first message is refused gets its box back in the middle.
  const changed = next(loadDraft(key));
  saveDraft(key, changed);
  setComments(key, changed.comments);
  setPageNotes(key, changed.notes);
  if (shown?.key === key) shown.change(next);
}

/** Adds to a draft, after what is already there. */
export function addToDraft(key: string, part: Partial<Draft>): void {
  const added = { ...EMPTY_DRAFT, ...part };
  if (!isResumeNote(added.text)) changeDraft(key, (draft) => joinDrafts(draft, added));
}

/** Takes everything of a draft along to another one, with the files that are still uploading. */
export function moveDraft(from: string, to: string): void {
  const draft = loadDraft(from);
  for (const upload of uploads.values()) if (upload.key === from) upload.key = to;
  if (!hasContent(draft)) return;
  addToDraft(to, draft);
  changeDraft(from, () => EMPTY_DRAFT);
}

/** Puts a message in the box to edit it. Resolves to what became of the words that stood there, when there were any. */
export async function editInBox(key: string, draft: Draft): Promise<string | null> {
  const before = loadDraft(key);
  if (!hasContent(before)) {
    changeDraft(key, () => draft);
    return null;
  }
  try {
    await api.stashDraft(key, before);
  } catch (e) {
    addToDraft(key, draft);
    return `Added to what you were writing, which could not be put aside: ${errorText(e)}`;
  }
  // A file still on its way arrives in this box, whatever else is in it by then.
  changeDraft(key, ({ attachments }) => ({ ...draft, attachments: [...draft.attachments, ...attachments.filter((a) => a.uploading)] }));
  return `What you were writing is put aside. ${KEYS.stash} in an empty box brings it back.`;
}

function settleUpload(id: string, done: ComposerAttachment | null) {
  const upload = uploads.get(id);
  if (!upload) return; // Taken out while it was uploading.
  uploads.delete(id);
  if (upload.chip.preview_url) URL.revokeObjectURL(upload.chip.preview_url);
  if (shown?.key === upload.key) shown.settle(id, done);
  else if (done) addToDraft(upload.key, { attachments: [done] });
}

function openDraft(key: string): Draft {
  const draft = loadDraft(key);
  const running = [...uploads.values()].filter((u) => u.key === key).map((u) => u.chip);
  return { ...draft, attachments: [...draft.attachments, ...running] };
}

function newId(prefix: string): string {
  return `${prefix}-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
}

function readAsDataUrl(file: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(new Error("it couldn't be read"));
    reader.readAsDataURL(file);
  });
}

/** The unsent message for one thread or project: its text, files, long pastes, quotes, comments on the code and notes on pages. */
export function useDraft(
  key: string,
  { onNotify, onAdded, onUploadFailed }: { onNotify?: (msg: string) => void; onAdded: () => void; onUploadFailed: () => void },
) {
  const [openKey, setOpenKey] = useState(key);
  const [own, setOwn] = useState(() => openDraft(key));
  const comments = useComments(key);
  const notes = usePageNotes(key);
  const draft = useMemo(() => ({ ...own, comments, notes }), [own, comments, notes]);

  if (openKey !== key) {
    setOpenKey(key);
    setOwn(openDraft(key));
  }

  useEffect(() => saveDraft(key, own), [key, own]);

  const put = useCallback(
    (next: Draft) => {
      setOwn(next);
      setComments(key, next.comments);
      setPageNotes(key, next.notes);
    },
    [key],
  );
  /** For everything but the comments and notes, which have actions of their own. */
  const change = useCallback(
    (next: (draft: Draft) => Partial<Draft>) =>
      setOwn((cur) => {
        const changed = { ...cur, ...next(cur) };
        // Once the box is empty, what comes next is a new message and not the one from the queue.
        return changed.queued && !hasContent(changed) ? { ...changed, queued: undefined } : changed;
      }),
    [],
  );
  const setText = useCallback((text: string) => change(() => ({ text })), [change]);

  const callbacks = useRef({ onNotify, onAdded, onUploadFailed });
  callbacks.current = { onNotify, onAdded, onUploadFailed };

  useEffect(() => {
    const box: Box = {
      key,
      change: (next) => {
        setOwn(next);
        callbacks.current.onAdded();
      },
      settle: (id, done) => {
        change(({ attachments }) => ({ attachments: attachments.flatMap((a) => (a.id !== id ? [a] : done ? [done] : [])) }));
        if (!done) callbacks.current.onUploadFailed();
      },
    };
    shown = box;
    return () => {
      if (shown === box) shown = null;
    };
  }, [key]);

  const clear = useCallback(() => {
    // Saved here as well, because sending the first message moves the box to a new thread straight away.
    saveDraft(key, EMPTY_DRAFT);
    put(EMPTY_DRAFT);
  }, [key, put]);

  const attachFiles = useCallback(
    async (files: File[]) => {
      const notify = (msg: string) => callbacks.current.onNotify?.(msg);
      const fits = files.filter((f) => f.size <= (isPicture(f) ? MAX_PICTURE_MB : MAX_UPLOAD_MB) * 1024 * 1024);
      const left = [
        fits.length > FILES_AT_ONCE && `Attached the first ${FILES_AT_ONCE} of ${files.length} files.`,
        fits.length < files.length && `Files over ${MAX_UPLOAD_MB} MB can't be uploaded. Type @ to point to one in the project instead.`,
      ].filter(Boolean);
      if (left.length) notify(left.join(" "));
      const jobs = fits.slice(0, FILES_AT_ONCE).map((file) => {
        const isImage = isPicture(file);
        const chip: ComposerAttachment = {
          id: newId("att"),
          filename: file.name || (isImage ? "screenshot.png" : "file"),
          mime_type: file.type || (isImage ? "image/png" : "application/octet-stream"),
          path: "",
          preview_url: isImage ? URL.createObjectURL(file) : "",
          is_image: isImage,
          uploading: true,
        };
        uploads.set(chip.id, { key, chip });
        return { file, chip };
      });
      if (jobs.length === 0) return;
      change(({ attachments }) => ({ attachments: [...attachments, ...jobs.map((j) => j.chip)] }));

      const work = jobs.values();
      const worker = async () => {
        for (const { file, chip } of work) {
          if (!uploads.has(chip.id)) continue;
          try {
            const ready = chip.is_image ? await readyPicture(file) : file;
            if (ready.size > MAX_UPLOAD_MB * 1024 * 1024) throw new Error(`it is larger than ${MAX_UPLOAD_MB} MB`);
            const { path, filename, mime_type, is_image, preview_url } = await api.uploadAttachment({
              filename: ready.name || chip.filename,
              mime_type: ready.type || undefined,
              data_base64: await readAsDataUrl(ready),
            });
            settleUpload(chip.id, { id: chip.id, path, filename, mime_type, is_image, preview_url });
          } catch (err) {
            settleUpload(chip.id, null);
            notify(`Couldn't attach ${chip.filename}: ${errorText(err)}`);
          }
        }
      };
      await Promise.all(Array.from({ length: UPLOADS_AT_ONCE }, worker));
    },
    [change, key],
  );

  /** Files dropped from Finder on the desktop app: used where they are, so there is no size limit. */
  const attachPaths = useCallback(
    async (paths: string[]) => {
      const notify = (msg: string) => callbacks.current.onNotify?.(msg);
      try {
        const found = (await api.attachPaths(paths)).attachments ?? [];
        for (const { path, filename, mime_type, is_image, preview_url } of found) {
          addToDraft(key, { attachments: [{ id: newId("att"), path, filename, mime_type, is_image, preview_url }] });
        }
        if (found.length < paths.length) {
          const missed = paths.length - found.length;
          notify(`${missed} ${missed === 1 ? "file" : "files"} couldn't be opened`);
        }
      } catch (err) {
        notify(`Couldn't attach that: ${errorText(err)}`);
      }
    },
    [key],
  );

  const detach = useCallback((id: string) => {
    const upload = uploads.get(id);
    if (upload?.chip.preview_url) URL.revokeObjectURL(upload.chip.preview_url);
    uploads.delete(id);
    change(({ attachments }) => ({ attachments: attachments.filter((a) => a.id !== id) }));
  }, [change]);

  const addSnippet = useCallback((content: string) => {
    const first = content.split(/\r?\n/).find((l) => l.trim())?.trim() || "Pasted text";
    const label = first.length > 28 ? `${first.slice(0, 27)}…` : first;
    const snippet: PastedSnippet = { id: newId("paste"), label, lines: content.split(/\r?\n/).length, content };
    change(({ snippets }) => ({ snippets: [...snippets, snippet] }));
  }, [change]);

  return { draft, put, change, setText, clear, attachFiles, attachPaths, detach, addSnippet };
}
