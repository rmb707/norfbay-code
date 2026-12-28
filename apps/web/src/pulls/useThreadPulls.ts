import { useEffect, useState } from "react";
import { pullRequests, type PullRequestLink } from "./pulls";

/** A pull request of the thread. `linked` is false for one that only shares the project folder's branch. */
export type ThreadPull = PullRequestLink & { linked: boolean };

const known = new Map<string, ThreadPull[]>();
const MAX_KNOWN_PULLS = 32;
const NONE: ThreadPull[] = [];

/** The pull requests of the open thread, newest first. They come with it, and change as the daemon learns more. */
export function useThreadPulls(threadId: string | null): ThreadPull[] {
  const [pulls, setPulls] = useState({ threadId, list: NONE });

  useEffect(() => {
    if (!threadId) return;
    let current = true;
    const show = (list: ThreadPull[]) => {
      known.delete(threadId);
      known.set(threadId, list);
      if (known.size > MAX_KNOWN_PULLS) {
        const oldest = known.keys().next().value;
        if (oldest !== undefined) known.delete(oldest);
      }
      if (current) setPulls({ threadId, list });
    };
    setPulls({ threadId, list: known.get(threadId) ?? NONE });
    const load = async (look: boolean) => {
      const { links, of_branch } = await pullRequests.ofThread(threadId, look);
      const list = links.map((link) => ({ ...link, linked: true }));
      if (of_branch) list.push({ ...of_branch, watch: null, linked: false });
      // Without looking, a branch's own pull request isn't part of the answer.
      else if (!look) list.push(...(known.get(threadId) ?? []).filter((old) => !old.linked && !links.some((link) => link.url === old.url)));
      show(list);
    };
    // The chip is a hint. Why it can't be read is said where someone asks for pull requests.
    const quietly = (look: boolean) => void load(look).catch(() => {});
    quietly(false);
    quietly(true);
    const onChange = (e: Event) => {
      if ((e as CustomEvent<{ threadId?: string }>).detail?.threadId === threadId) quietly(false);
    };
    const onTurn = (e: Event) => {
      const finishedTid = (e as CustomEvent<{ threadId?: string }>).detail?.threadId;
      if (!finishedTid || finishedTid === threadId) quietly(true);
    };
    window.addEventListener("nb-pull-requests-changed", onChange);
    window.addEventListener("nb-turn-complete", onTurn);
    return () => {
      current = false;
      window.removeEventListener("nb-pull-requests-changed", onChange);
      window.removeEventListener("nb-turn-complete", onTurn);
    };
  }, [threadId]);

  return pulls.threadId === threadId ? pulls.list : NONE;
}
