import { useState } from "react";
import { Download } from "lucide-react";
import { CopyButton } from "../components/CopyButton";
import { fenced } from "../composer/message";
import { addToDraft } from "../composer/useDraft";
import { SaveLink } from "../files/FileItems";
import { clock } from "./RecordingBar";
import { PRIMARY, ResultView } from "./ResultView";
import { ReplaySteps } from "./replay/ReplaySteps";
import { ReplayTimeline } from "./replay/ReplayTimeline";
import { ReplayVideo } from "./replay/ReplayVideo";
import { useReplay, type ReplayStep } from "./replay/useReplay";

export interface Recording {
  title: string;
  seconds: number;
  steps: ReplayStep[];
  playwright: string;
  video: string | null;
  video_problem: string | null;
}

/** What someone did on a page: to watch, to read, or to keep as a test. */
export function RecordingView({ recording: { title, seconds, steps, playwright, video, video_problem }, draft, onAdded, onClose }: { recording: Recording; draft: string; onAdded: () => void; onClose: () => void }) {
  const [shown, setShown] = useState<"steps" | "test">("steps");
  const replay = useReplay({ steps, seconds, video });
  const list = steps.map((step, at) => `${at + 1}. ${step.text}`).join("\n");
  const add = () => {
    addToDraft(draft, { text: shown === "steps" ? `What I did on the page, with the names it uses:\n\n${list}` : `What I did on the page, as a Playwright test:\n\n${fenced(playwright, "ts")}` });
    onClose();
    onAdded();
  };
  return (
    <ResultView
      title={title || "Recording"}
      about={`${clock(seconds)}, ${steps.length === 1 ? "1 step" : `${steps.length} steps`}`}
      onClose={onClose}
      actions={
        <>
          {video && (
            <SaveLink path={video} name={video.split(/[\\/]/).pop() || video} className="nb-tool-btn mr-auto">
              <Download className="h-3.5 w-3.5" />
              Save the video
            </SaveLink>
          )}
          <CopyButton text={shown === "steps" ? list : playwright} label="Copy" className="nb-tool-btn" />
          <button type="button" onClick={add} className={PRIMARY}>
            Add to message
          </button>
        </>
      }
    >
      <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto px-3 pb-2">
        <ReplayVideo replay={replay} video={video} problem={video_problem} />
        <ReplayTimeline replay={replay} listed={shown === "steps"} />
        <div role="group" aria-label="Show it as" className="nb-segmented-glass flex w-fit shrink-0 gap-0.5 rounded-[9px] p-0.5">
          {(
            [
              ["steps", "Steps"],
              ["test", "Playwright test"],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              aria-pressed={shown === id}
              onClick={() => setShown(id)}
              className={`h-6 rounded-[7px] px-2.5 text-[11.5px] font-medium transition-colors touch:h-10 ${shown === id ? "nb-segmented-pill-active text-[var(--fg)]" : "text-[var(--fg-muted)] hover:text-[var(--fg)]"}`}
            >
              {label}
            </button>
          ))}
        </div>
        {shown === "steps" ? (
          <ReplaySteps steps={steps} step={replay.step} goToStep={replay.goToStep} />
        ) : (
          <pre tabIndex={0} aria-label="Playwright test" className="min-h-28 flex-1 overflow-auto rounded-lg bg-[var(--code-bg)] p-2.5 font-mono text-[11px] leading-relaxed">
            {playwright}
          </pre>
        )}
      </div>
    </ResultView>
  );
}
