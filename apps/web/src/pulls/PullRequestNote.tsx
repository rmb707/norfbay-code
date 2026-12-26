import { useState } from "react";
import { ChevronRight, Eye, GitPullRequest } from "lucide-react";
import { errorText } from "../api";
import { openPullRequest, pullRequests } from "./pulls";

/** Under a message about a pull request or an issue: what the agent got with it, and how to stop being woken. */
export function PullRequestNote({ meta, threadId }: { meta: { kind?: string; url?: string; sent?: string; watch?: boolean }; threadId: string }) {
  const [open, setOpen] = useState(false);
  const [stopped, setStopped] = useState("");
  const { url, sent, watch } = meta;
  if (!url || !sent) return null;
  const button = "inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 font-medium hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:min-h-11";
  return (
    <div data-pull-note={watch ? "watch" : "ask"} className="mt-2 text-[11.5px] text-[var(--fg-muted)]">
      <div className="-mx-1.5 flex flex-wrap items-center gap-x-0.5">
        <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className={button}>
          <ChevronRight aria-hidden="true" className={`h-3 w-3 transition-transform duration-150 ${open ? "rotate-90" : ""}`} />
          What the agent got
        </button>
        {meta.kind === "pull_request" && !/\/issues\/\d+$/.test(url) && (
          <button type="button" onClick={() => openPullRequest({ url })} className={button}>
            <GitPullRequest aria-hidden="true" className="h-3 w-3" />
            Open
          </button>
        )}
        {watch && (
          <button
            type="button"
            disabled={stopped !== ""}
            onClick={() =>
              void pullRequests.watch(threadId, url, false).then(
                () => setStopped("Stopped"),
                (err) => setStopped(errorText(err)),
              )
            }
            className={button}
          >
            <Eye aria-hidden="true" className="h-3 w-3" />
            {stopped || "Stop keeping an eye on it"}
          </button>
        )}
      </div>
      {open && (
        <pre tabIndex={0} role="region" aria-label="What the agent got" className="nb-reveal mt-1.5 max-h-72 overflow-auto whitespace-pre-wrap rounded-xl bg-[var(--code-bg)] px-3 py-2 font-mono text-[11px] leading-[1.6] [overflow-wrap:anywhere]">
          {sent}
        </pre>
      )}
    </div>
  );
}
