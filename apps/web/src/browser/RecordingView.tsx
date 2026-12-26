import { useRef, useState } from "react";
import { Download } from "lucide-react";
import { CopyButton } from "../components/CopyButton";
import { fenced } from "../composer/message";
import { addToDraft } from "../composer/useDraft";
import { SaveLink } from "../files/FileItems";
import { fileUrl } from "./attachFile";
import { clock } from "./RecordingBar";
import { PRIMARY, ResultView } from "./ResultView";

export interface Recording {
  title: string;
  seconds: number;
  steps: Array<{ at: number; text: string }>;
  playwright: string;
  video: string | null;
  video_problem: string | null;
}

/** What someone did on a page: to watch, to read, or to keep as a test. */
export function RecordingView({ recording: { title, seconds, steps, playwright, video, video_problem }, draft, onAdded, onClose }: { recording: Recording; draft: string; onAdded: () => void; onClose: () => void }) {
  const [shown, setShown] = useState<"steps" | "test">("steps");
  const videoRef = useRef<HTMLVideoElement>(null);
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
      <div className="flex min-h-0 flex-1 flex-col gap-2 px-3 pb-2">
        {video ? (
          <video ref={videoRef} src={fileUrl(video)} controls playsInline preload="auto" aria-label="Video of the recording" className="max-h-[55%] w-full shrink-0 rounded-lg bg-black object-contain" />
        ) : (
          <p role="status" className="rounded-lg bg-[var(--warning)]/10 px-3 py-2 text-[12px]">
            There is no video of this: {video_problem}. The steps are complete.
          </p>
        )}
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
          <ol aria-label="Steps" className="min-h-0 flex-1 overflow-y-auto">
            {steps.map((step, at) => (
              <li key={at}>
                <button
                  type="button"
                  disabled={!video}
                  title={video ? "Show this in the video" : undefined}
                  onClick={() => {
                    if (videoRef.current) videoRef.current.currentTime = step.at;
                  }}
                  className="flex w-full items-baseline gap-2.5 rounded-lg px-2 py-1 text-left enabled:hover:bg-[var(--surface-hover)] touch:min-h-11 touch:items-center"
                >
                  <span className="w-8 shrink-0 text-right text-[11px] tabular-nums text-[var(--fg-subtle)]">{clock(step.at)}</span>
                  <span className="min-w-0 [overflow-wrap:anywhere]">{step.text}</span>
                </button>
              </li>
            ))}
          </ol>
        ) : (
          <pre tabIndex={0} aria-label="Playwright test" className="min-h-0 flex-1 overflow-auto rounded-lg bg-[var(--code-bg)] p-2.5 font-mono text-[11px] leading-relaxed">
            {playwright}
          </pre>
        )}
      </div>
    </ResultView>
  );
}
