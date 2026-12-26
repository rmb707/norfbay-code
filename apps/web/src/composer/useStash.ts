import { Archive } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { api, errorText } from "../api";
import { KEYS } from "../shortcuts";
import type { StashedDraft } from "../types";
import type { Draft } from "./drafts";
import { EMPTY_DRAFT, hasContent, joinDrafts, shortMessage } from "./message";
import type { Pick } from "./PickList";
import { typingElsewhere } from "./useFileDrop";

export type Notify = (message: string, options?: { actionLabel?: string; onAction?: () => void; tone?: "danger" }) => void;

interface Box {
  draftKey: string;
  draft: Draft;
  put: (draft: Draft) => void;
  clear: () => void;
  focus: () => void;
  notify: Notify;
}

function ago(iso: string): string {
  const minutes = Math.floor((Date.now() - Date.parse(iso)) / 60_000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes} min ago`;
  if (minutes < 24 * 60) return `${Math.floor(minutes / 60)} h ago`;
  return new Date(iso).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

/** Puts the message in the box aside, and brings back the ones put aside before. ⌘S does the one that fits. */
export function useStash(box: Box) {
  const [kept, setKept] = useState<StashedDraft[] | null>(null);
  const boxRef = useRef(box);
  boxRef.current = box;

  const bringBack = async ({ id, draft }: StashedDraft) => {
    const { draft: typed, put, focus, notify } = boxRef.current;
    setKept(null);
    put(joinDrafts(typed, { ...EMPTY_DRAFT, ...draft }));
    focus();
    // In the box first and deleted second, so that a lost connection never loses the text.
    await api.deleteStashedDraft(id).catch((e) => notify(`It is in the message box, and still in the list as well: ${errorText(e)}`, { tone: "danger" }));
  };

  const open = async () => {
    try {
      const { drafts } = await api.stashedDrafts();
      if (drafts.length === 0) box.notify(`Nothing is put aside. ${KEYS.stash} with text in the box puts it aside.`);
      else if (drafts.length === 1 && !hasContent(boxRef.current.draft)) await bringBack(drafts[0]);
      else {
        setKept(drafts);
        boxRef.current.focus();
      }
    } catch (e) {
      boxRef.current.notify(`Could not get the messages put aside: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const putAside = async () => {
    const { draftKey, draft, clear, notify } = boxRef.current;
    if (draft.attachments.some((a) => a.uploading)) return notify("Files are still being uploaded. Try again when they are done.");
    try {
      await api.stashDraft(draftKey, draft);
      // Words typed in the meantime stay in the box, with the rest of the message around them.
      if (boxRef.current.draftKey === draftKey && boxRef.current.draft === draft) clear();
      const byTouch = window.matchMedia("(pointer: coarse)").matches;
      notify(byTouch ? "Put aside. The + menu brings it back." : `Put aside. ${KEYS.stash} in an empty box brings it back.`);
    } catch (e) {
      notify(`Could not put this aside: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const remove = async (item: StashedDraft) => {
    const { notify, draftKey } = boxRef.current;
    const left = (kept ?? []).filter(({ id }) => id !== item.id);
    try {
      await api.deleteStashedDraft(item.id);
      setKept(left.length > 0 ? left : null);
      notify("Deleted", {
        actionLabel: "Undo",
        onAction: () =>
          void api.stashDraft(draftKey, { ...EMPTY_DRAFT, ...item.draft }).then(
            () => notify("Put aside again"),
            (e) => notify(`Could not undo that: ${errorText(e)}`, { tone: "danger" }),
          ),
      });
    } catch (e) {
      notify(`Could not delete it: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const actions = useRef({ open, putAside });
  actions.current = { open, putAside };
  const close = useCallback(() => setKept(null), []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key.toLowerCase() !== "s" || !(e.metaKey || e.ctrlKey) || e.shiftKey || e.altKey || e.defaultPrevented) return;
      if ((e.target as Element | null)?.closest?.(".xterm")) return; // Pauses the output there.
      e.preventDefault(); // Nobody wants to save the page.
      const elsewhere = typingElsewhere(e.target, null) && !(e.target as Element).closest("[data-composer-shell]");
      if (e.repeat || elsewhere || document.querySelector("[role='dialog'][aria-modal='true']")) return;
      void (hasContent(boxRef.current.draft) ? actions.current.putAside() : actions.current.open());
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  useEffect(() => close, [box.draftKey, close]);

  const picks: (Pick & { item: StashedDraft })[] = (kept ?? []).map((item) => ({
    key: item.id,
    item,
    icon: Archive,
    label: shortMessage({ ...EMPTY_DRAFT, ...item.draft }, 120),
    detail: [item.thread_title, ago(item.created_at)].filter(Boolean).join(" · "),
    onRemove: () => void remove(item),
  }));
  return { isOpen: kept !== null, picks, open, close, putAside, bringBack };
}
