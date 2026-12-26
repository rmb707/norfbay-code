import { useEffect, useRef, useState, type ReactNode } from "react";
import { api, errorText, type SidebarSettings } from "../api";
import { MoveMenu, SnoozeDate, SnoozeMenu } from "../components/ThreadMenus";
import { projectName } from "../modelLabels";
import { wakeTime } from "../snooze";
import { pickedThreads, pickThreads } from "../threadSelection";
import { threadStatus } from "../threadStatus";
import type { ProjectTreeNode, Thread, ThreadBefore, ThreadChange } from "../types";
import type { MenuAnchor } from "../components/RowMenu";
import type { Toast } from "../components/Notices";

/** How long a change can be taken back. */
const UNDO_MS = 6_000;

type Notify = (message: string, opts?: { tone?: Toast["tone"]; actionLabel?: string; onAction?: () => void; durationMs?: number }) => void;

const threadsIn = (tree: ProjectTreeNode[]) => tree.flatMap((node) => node.threads);

/** The fields of each thread as the change leaves them, so that it shows before it is saved. */
function outcome(tree: ProjectTreeNode[], ids: string[], change: ThreadChange): Map<string, Partial<Thread>> {
  const first = Math.min(1, ...threadsIn(tree).map((tn) => tn.thread.pinned ?? 1)) - ids.length;
  const fields = (at: number): Partial<Thread> => {
    switch (change.action) {
      case "settle": return { status: "completed", snoozed_until: null, woke_at: null };
      case "reopen": return { status: "active" };
      case "archive": return { status: "archived" };
      case "pin": return { pinned: first + at };
      case "unpin": return { pinned: null };
      case "snooze": return { status: "active", snoozed_until: change.until, woke_at: null };
      case "wake": return { snoozed_until: null, woke_at: null };
      case "move": return { project_id: change.project_id };
      case "rename": return { title: change.title, named_by: "person" };
    }
  };
  return new Map(ids.map((id, at) => [id, fields(at)]));
}

/** Gives threads these fields and puts each under the project it is in by then. Archived ones leave the tree. */
function placed(tree: ProjectTreeNode[], patches: Map<string, Partial<Thread>>, read = false): ProjectTreeNode[] {
  const touched = threadsIn(tree)
    .filter((tn) => patches.has(tn.thread.id))
    .map((tn) => ({
      ...tn,
      thread: { ...tn.thread, ...patches.get(tn.thread.id) },
      ...(read && ["done", "error", "update"].includes(threadStatus(tn)) && { live_status: "idle" as const, live_detail: null }),
    }))
    .filter((tn) => tn.thread.status !== "archived");
  return tree.map((node) => {
    const here = touched.filter((tn) => tn.thread.project_id === node.project.id);
    if (!here.length && !node.threads.some((tn) => patches.has(tn.thread.id))) return node;
    const mine = new Map(here.map((tn) => [tn.thread.id, tn]));
    const stay = node.threads.flatMap((tn) => {
      if (!patches.has(tn.thread.id)) return [tn];
      const now = mine.get(tn.thread.id);
      mine.delete(tn.thread.id);
      return now ? [now] : [];
    });
    return { ...node, threads: [...mine.values(), ...stay] };
  });
}

/** What was done, in words. */
function told(change: ThreadChange, count: number, tree: ProjectTreeNode[]): string {
  const say = (one: string, many: string) => (count === 1 ? one : `${count} threads ${many}`);
  switch (change.action) {
    case "settle": return say("Thread settled", "settled");
    case "reopen": return say("Thread reopened", "reopened");
    case "archive": return say("Thread archived", "archived");
    case "pin": return say("Thread pinned", "pinned");
    case "unpin": return say("Thread unpinned", "unpinned");
    case "snooze": return `${say("Snoozed", "snoozed")} until ${wakeTime(change.until)}`;
    case "wake": return say("Thread is back in its project", "are back in their projects");
    case "move": {
      const to = tree.find((node) => node.project.id === change.project_id);
      return `${say("Moved", "moved")} to ${to ? projectName(to.project.title) : "another project"}`;
    }
    case "rename": return `Renamed to “${change.title}”`;
  }
}

/** Everything a person does to put threads in order. Each change shows at once, and can be taken back for a few seconds. */
export function useOrganizeThreads({ tree, nodes, setTree, onEdit, change, notify, refreshAll, arrangement, setArrangement, onHide, onOpen }: {
  /** The latest tree, also between two renders. */
  tree: { current: ProjectTreeNode[] };
  nodes: ProjectTreeNode[];
  setTree: (edit: (tree: ProjectTreeNode[]) => ProjectTreeNode[]) => void;
  /** The same change for a thread that is loaded with its messages. */
  onEdit: (threadId: string, fields: Partial<Thread>) => void;
  /** Shows a change, saves it, and takes it back if that fails. */
  change: <T>(show: () => void, save: () => Promise<T>) => Promise<T>;
  notify: Notify;
  refreshAll: () => Promise<void>;
  /** How projects are sorted. */
  arrangement: SidebarSettings;
  setArrangement: (arrangement: SidebarSettings) => void;
  /** Threads that are gone from view. Answers with the one that was open. */
  onHide: (ids: string[]) => string | null;
  onOpen: (threadId: string) => void;
}) {
  const [menu, setMenu] = useState<{ kind: "snooze" | "date" | "move"; ids: string[]; anchor: MenuAnchor } | null>(null);
  /** What ⌘Z takes back, the latest last. */
  const undos = useRef<{ run: () => void; until: number }[]>([]);

  const show = (fields: Map<string, Partial<Thread>>, read = false) => {
    setTree((prev) => placed(prev, fields, read));
    for (const [id, patch] of fields) onEdit(id, patch);
  };

  const offerUndo = (message: string, takeBack: () => Promise<void>, tone?: Toast["tone"]) => {
    const undo = {
      until: Date.now() + UNDO_MS,
      run: () => {
        undos.current = undos.current.filter((other) => other !== undo);
        void takeBack();
      },
    };
    undos.current = [...undos.current.filter((other) => other.until > Date.now()), undo];
    notify(message, { actionLabel: "Undo", onAction: undo.run, durationMs: UNDO_MS, tone });
  };

  const reasons = (failed: { title: string | null; error: string }[]) =>
    failed.length === 1 ? `“${failed[0].title ?? "A thread"}” stays as it is: ${failed[0].error}` : `${failed.length} threads stay as they are. ${failed[0].error}`;

  const organize = async (ids: string[], wanted: ThreadChange, quiet = false) => {
    if (!ids.length) return;
    if (ids.some((id) => pickedThreads().has(id))) pickThreads([], null);
    let answer;
    try {
      answer = await change(() => show(outcome(tree.current, ids, wanted), wanted.action === "settle"), () => api.organizeThreads(ids, wanted));
    } catch (e) {
      notify(errorText(e), { tone: "danger" });
      return;
    }
    const { before, failed } = answer;
    if (!before.length) {
      notify(reasons(failed), { tone: "warning" });
      return;
    }
    const open = wanted.action === "archive" ? onHide(before.map((t) => t.id)) : null;
    if (quiet && !failed.length) return;
    const message = told(wanted, before.length, tree.current);
    offerUndo(failed.length ? `${message}. ${reasons(failed)}` : message, () => takeBack(before, wanted, open), failed.length ? "warning" : undefined);
  };

  const takeBack = async (before: ThreadBefore[], wanted: ThreadChange, open: string | null) => {
    try {
      const fields = new Map(before.map(({ id, project_id, title, status, pinned, snoozed_until, woke_at, named_by }) => [
        id,
        wanted.action === "rename" ? { title, named_by }
          : wanted.action === "move" ? { project_id }
          : wanted.action === "pin" || wanted.action === "unpin" ? { pinned: pinned ?? null }
          : { status, snoozed_until: snoozed_until ?? null, woke_at: woke_at ?? null },
      ]));
      const { failed } = await change(() => show(fields), () => api.putThreadsBack(before, wanted));
      if (open && !failed.length) onOpen(open);
      if (failed.length) notify(reasons(failed), { tone: "warning" });
      else notify("Undone");
    } catch (e) {
      notify(`Could not undo it: ${errorText(e)}`, { tone: "danger" });
    }
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.key.toLowerCase() !== "z" || !(e.metaKey || e.ctrlKey) || e.shiftKey || e.altKey) return;
      if ((e.target as HTMLElement).closest?.("input, textarea, select, [contenteditable], .xterm")) return;
      const last = undos.current.findLast((undo) => undo.until > Date.now());
      if (!last) return;
      e.preventDefault();
      last.run();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const orderPinned = async (ids: string[]) => {
    try {
      await change(() => show(new Map(ids.map((id, i) => [id, { pinned: i + 1 }]))), () => api.orderPinnedThreads(ids));
    } catch (e) {
      notify(`The order was not saved: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const arrange = async (changes: Partial<SidebarSettings>) => {
    const before = arrangement;
    const save = async (next: Partial<SidebarSettings>) => {
      setArrangement({ ...before, ...next });
      try {
        await change(() => {}, () => api.saveSidebar(next));
        return true;
      } catch (e) {
        setArrangement(before);
        notify(`The order was not saved: ${errorText(e)}`, { tone: "danger" });
        return false;
      }
    };
    const dragged = changes.project_order && changes.project_sort === "manual" && before.project_sort !== "manual";
    if ((await save(changes)) && dragged) offerUndo("Projects now stay in your order", async () => void (await save(before)));
  };

  // Pins used to belong to one browser. The same goes for how projects are sorted. Each one hands over its own once. The old list stays, for an older version of the app.
  const known = nodes.length > 0;
  useEffect(() => {
    if (!known) return;
    try {
      if (localStorage.getItem("nb-code-pins-handed-over")) return;
      const saved: unknown = JSON.parse(localStorage.getItem("nb-code-pinned-threads") ?? "[]");
      const threads = new Map(threadsIn(tree.current).map((tn) => [tn.thread.id, tn.thread]));
      const mine = Array.isArray(saved) ? saved.filter((id) => threads.has(id) && threads.get(id)!.pinned == null) : [];
      const theirs = [...threads.values()].filter((t) => t.pinned != null).sort((a, b) => a.pinned! - b.pinned!).map((t) => t.id);
      const done = () => localStorage.setItem("nb-code-pins-handed-over", "1");
      const sort = localStorage.getItem("nb-code-project-sort");
      if (sort && !arrangement.project_sort) void api.saveSidebar({ project_sort: sort }).then(refreshAll).catch(() => {});
      if (mine.length) void api.orderPinnedThreads([...theirs, ...mine]).then(done).then(refreshAll).catch(() => {});
      else done();
    } catch {
      // Storage is disabled, so nothing was saved there.
    }
  }, [known]);

  // Choosing a date replaces the menu before that one closes itself.
  const close = () => setMenu((now) => (now === menu ? null : now));
  const picked = menu ? threadsIn(nodes).filter((tn) => menu.ids.includes(tn.thread.id)) : [];
  const snooze = (until: string) => void organize(menu!.ids, { action: "snooze", until });
  const menus: ReactNode =
    menu?.kind === "snooze" ? (
      <SnoozeMenu
        anchor={menu.anchor}
        working={picked.some((tn) => threadStatus(tn) === "working")}
        onChoose={snooze}
        onPickDate={() => setMenu({ ...menu, kind: "date" })}
        onClose={close}
      />
    ) : menu?.kind === "date" ? (
      <SnoozeDate anchor={menu.anchor} onChoose={snooze} onClose={close} />
    ) : menu ? (
      <MoveMenu
        anchor={menu.anchor}
        nodes={nodes}
        from={picked.map((tn) => tn.thread.project_id)}
        onChoose={(project_id) => void organize(menu.ids, { action: "move", project_id })}
        onClose={close}
      />
    ) : null;
  /** Opens where it was asked for, or below the header when that was the keyboard. */
  const open = (kind: "snooze" | "move") => (ids: string[], anchor?: MenuAnchor) =>
    setMenu({ kind, ids, anchor: anchor ?? { x: window.innerWidth / 2 - 130, y: 96 } });

  return { organize, orderPinned, arrange, openSnooze: open("snooze"), openMove: open("move"), menus };
}
