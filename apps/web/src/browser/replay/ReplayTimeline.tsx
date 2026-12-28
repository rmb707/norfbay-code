import type { KeyboardEvent } from "react";
import { Maximize2, Pause, Play, SkipBack, SkipForward } from "lucide-react";
import { clock } from "../RecordingBar";
import type { ReplayState } from "./useReplay";

/** Safari on an iPhone has only this one. */
type PhoneVideo = HTMLVideoElement & { webkitEnterFullscreen?: () => void };

/** Every step of a recording on one line, to move through it with the mouse, a finger or the keyboard. `listed`: the list of steps below shows which one it is. */
export function ReplayTimeline({ replay, listed }: { replay: ReplayState; listed: boolean }) {
  const { steps, length, time, step, hasPicture, playing, videoRef, go, goToStep, toggle } = replay;
  const part = (at: number) => `${length > 0 ? (at / length) * 100 : 0}%`;
  const about = step < 0 ? "Before the first step" : `Step ${step + 1} of ${steps.length}: ${steps[step].text}`;
  const fullScreen = () => {
    const video = videoRef.current as PhoneVideo | null;
    if (video?.requestFullscreen) video.requestFullscreen().catch(() => {}); // the person or the browser said no
    else video?.webkitEnterFullscreen?.();
  };
  const keys = (e: KeyboardEvent) => {
    const move = {
      ArrowLeft: () => go(time - 1),
      ArrowDown: () => go(time - 1),
      ArrowRight: () => go(time + 1),
      ArrowUp: () => go(time + 1),
      PageUp: () => goToStep(step - 1),
      PageDown: () => goToStep(step + 1),
      Home: () => go(0),
      End: () => go(length),
      " ": toggle,
    }[e.key];
    if (!move || e.ctrlKey || e.metaKey || e.altKey) return;
    e.preventDefault();
    move();
  };
  // One that can't be used stays where the keyboard is, so it is not `disabled`.
  const off = "aria-disabled:opacity-40";
  return (
    <div role="group" aria-label="Replay" className="flex shrink-0 flex-col">
      <div className="flex items-center gap-1 touch:flex-wrap">
        <button type="button" aria-label="Previous step" title="Previous step" aria-disabled={step <= 0} onClick={() => goToStep(step - 1)} className={`nb-tool-btn ${off}`}>
          <SkipBack className="h-3.5 w-3.5" />
        </button>
        {hasPicture && (
          <button type="button" aria-label={playing ? "Pause" : "Play"} title={playing ? "Pause" : "Play"} onClick={toggle} className="nb-tool-btn">
            {playing ? <Pause className="h-3.5 w-3.5" /> : <Play className="h-3.5 w-3.5" />}
          </button>
        )}
        <button type="button" aria-label="Next step" title="Next step" aria-disabled={step >= steps.length - 1} onClick={() => goToStep(step + 1)} className={`nb-tool-btn ${off}`}>
          <SkipForward className="h-3.5 w-3.5" />
        </button>
        {/* A finger gets the whole width to move on. */}
        <div className="relative mx-1 h-7 min-w-0 flex-1 touch:order-first touch:mx-0 touch:h-11 touch:basis-full">
          <input
            type="range"
            aria-label="Moment of the recording"
            aria-valuetext={`${clock(time)} of ${clock(length)}. ${about}`}
            min={0}
            max={length}
            step={0.05}
            value={time}
            onChange={(e) => go(Number(e.target.value))}
            onKeyDown={keys}
            className="peer absolute inset-0 m-0 h-full w-full cursor-pointer opacity-0"
          />
          {/* Drawn here because browsers draw a slider each in their own way, and the steps have to be at the right place on it. */}
          <div aria-hidden="true" className="pointer-events-none absolute inset-x-2 inset-y-0 peer-focus-visible:[&>:last-child]:outline-2 peer-focus-visible:[&>:last-child]:outline-offset-2 peer-focus-visible:[&>:last-child]:outline-[var(--accent)]">
            <div className="absolute inset-x-0 top-1/2 h-1 -translate-y-1/2 rounded-full bg-[var(--fg-subtle)]/35">
              <div className="h-full rounded-full bg-[var(--accent)]" style={{ width: part(time) }} />
            </div>
            {steps.map(({ at }, nth) => (
              <span
                key={nth}
                data-replay-mark
                className={`absolute top-1/2 w-0.5 -translate-x-1/2 -translate-y-1/2 rounded-full ${nth === step ? "h-4 bg-[var(--fg)]" : "h-2.5 bg-[var(--fg-muted)]"}`}
                style={{ left: part(at) }}
              />
            ))}
            <span className="absolute top-1/2 h-3.5 w-3.5 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-[var(--surface)] bg-[var(--accent)]" style={{ left: part(time) }} />
          </div>
        </div>
        <span className="ml-auto shrink-0 text-[11px] tabular-nums text-[var(--fg-muted)]">
          {clock(time)} / {clock(length)}
        </span>
        {hasPicture && (
          <button type="button" aria-label="Full screen" title="Full screen" onClick={fullScreen} className="nb-tool-btn">
            <Maximize2 className="h-3.5 w-3.5" />
          </button>
        )}
      </div>
      <p aria-live={playing ? "off" : "polite"} data-replay-now className={listed ? "sr-only" : "truncate px-1.5 text-[11.5px] text-[var(--fg-muted)]"}>
        {about}
      </p>
    </div>
  );
}
