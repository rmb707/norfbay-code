import { useEffect, useRef, useState } from "react";
import { Check, Loader2, MicOff, Sparkles, X } from "lucide-react";
import { Tooltip } from "../components/Tooltip";
import { declineRiku, dropDictation, finishDictation, writeDown, type Dictation } from "./dictation";
import { RIKU_STYLE_STORAGE_KEY, RikuWaveMound, type RikuVisualMode } from "./RikuVoiceCanvas";

/** How long a recording that was thrown away can be brought back. */
const REGRET_MS = 10_000;

const clock = (ms: number) => `${Math.floor(ms / 60_000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, "0")}`;

function savedVisualMode(): RikuVisualMode {
  try {
    return localStorage.getItem(RIKU_STYLE_STORAGE_KEY) === "runes" ? "runes" : "starlight";
  } catch {
    return "starlight";
  }
}

function Clock({ since }: { since: number }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(timer);
  }, []);
  return (
    <span className="inline-flex shrink-0 items-center gap-1.5 text-[12px] text-[var(--fg-muted)] tabular-nums">
      <span
        aria-hidden="true"
        className="size-1.5 rounded-full bg-[#8ce6ff] shadow-[0_0_8px_rgba(140,230,255,0.85)] animate-pulse"
      />
      <span>{clock(Math.max(0, now - since))}</span>
    </span>
  );
}

/** Stands where the buttons of the message box are while someone speaks — themed with Riku's Way to the Dawn arc. */
export function DictationBar({
  dictation,
  elsewhere,
  onDone,
}: {
  dictation: Extract<Dictation, { since: number }>;
  elsewhere: boolean;
  onDone: () => void;
}) {
  const { phase, since } = dictation;
  const listening = phase === "recording";
  const writing = phase === "writing";
  const activeStage = listening || writing;
  const offering = phase === "offer";
  const size = "bytes" in dictation ? `${Math.round(dictation.bytes / 1_000_000)} MB` : "";
  const newer = "newer" in dictation && dictation.newer;
  const [visualMode, setVisualMode] = useState<RikuVisualMode>(savedVisualMode);
  const latest = useRef(onDone);
  latest.current = onDone;

  const toggleVisualMode = () => {
    setVisualMode((prev) => {
      const next: RikuVisualMode = prev === "starlight" ? "runes" : "starlight";
      try {
        localStorage.setItem(RIKU_STYLE_STORAGE_KEY, next);
      } catch {
        // Storage optional
      }
      return next;
    });
  };

  useEffect(() => {
    // Before anything else: here Escape doesn't stop the agent, and Return doesn't send.
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey || e.isComposing) return;
      const target = e.target instanceof Element ? e.target : document.body;
      if (target !== document.body && !target.closest("[data-composer-shell]")) return;
      const finishes = e.key === "Enter" && !target.closest("button");
      if (e.key !== "Escape" && !finishes) return;
      e.preventDefault();
      e.stopPropagation();
      if (finishes) finishDictation();
      else dropDictation();
      latest.current();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);

  if (activeStage) {
    return (
      <div
        data-dictation={phase}
        data-riku-theme="way-to-the-dawn"
        role="group"
        aria-label="Dictation"
        className="nb-reveal relative flex flex-col px-2.5 pb-2.5 pt-0.5"
      >
        <div className="relative flex items-end gap-2">
          <div className="flex shrink-0 items-center gap-1 pb-0.5">
            <Tooltip label="Discard" shortcut="Esc" side="top">
              <button
                type="button"
                aria-label="Discard the dictation"
                onClick={() => (dropDictation(), onDone())}
                className="nb-composer-icon"
              >
                <X className="size-4" />
              </button>
            </Tooltip>
            <Tooltip
              label={visualMode === "starlight" ? "Switch to Twilight Runes" : "Switch to Dawn Starlight"}
              side="top"
            >
              <button
                type="button"
                aria-label="Switch Riku visual style"
                data-riku-style-toggle={visualMode}
                onClick={toggleVisualMode}
                className="nb-composer-icon text-[var(--fg-muted)] hover:text-[#9de4ff]"
              >
                <Sparkles className="size-3.5" />
              </button>
            </Tooltip>
          </div>

          <div className="relative flex min-w-0 flex-1 flex-col items-center">
            <p
              role="status"
              className={
                listening
                  ? "sr-only"
                  : "nb-shimmer-text pointer-events-none absolute top-0 left-1 z-10 text-[11.5px] font-medium"
              }
            >
              {listening ? "Listening" : "Writing it down"}
            </p>
            <RikuWaveMound phase={listening ? "recording" : "writing"} mode={visualMode} />
          </div>

          <div className="flex shrink-0 items-center gap-2 pb-0.5">
            {listening && elsewhere && (
              <span className="shrink-0 text-[11.5px] text-[var(--fg-muted)]">For the thread you came from</span>
            )}
            {listening && <Clock since={since} />}
            <Tooltip label="Write it down" hint="On this computer. Nothing is uploaded." shortcut="↵" side="top">
              <button
                type="button"
                aria-label="Write it down"
                disabled={!listening}
                onClick={() => (finishDictation(), onDone())}
                className="flex size-8 shrink-0 items-center justify-center rounded-full bg-[linear-gradient(135deg,#6e48d6_0%,#64b5ff_62%,#ffd479_100%)] text-[#090b14] shadow-[0_0_16px_rgba(125,211,252,0.34)] transition hover:brightness-110 active:scale-[0.96] disabled:opacity-60 touch:size-11"
              >
                {listening ? <Check className="size-4 stroke-[2.4]" /> : <Loader2 className="size-4 animate-spin" />}
              </button>
            </Tooltip>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div data-dictation={phase} role="group" aria-label="Dictation" className="nb-reveal relative flex h-[38px] items-center gap-2 px-2.5 pb-2.5 touch:h-[54px]">
      <Tooltip label="Discard" shortcut="Esc" side="top">
        <button type="button" aria-label="Discard the dictation" onClick={() => (dropDictation(), onDone())} className="nb-composer-icon">
          <X className="size-4" />
        </button>
      </Tooltip>
      <p role="status" className={`min-w-0 flex-1 text-[12.5px] ${offering ? "text-[var(--fg)]" : "nb-shimmer-text truncate"}`}>
        {offering
          ? newer
            ? `A newer Riku is out. Download ${size}?`
            : `Riku writes English on this computer. Download ${size}?`
          : phase === "asking"
            ? "Waiting for the microphone"
            : `Downloading Riku, ${size}`}
      </p>
      {offering ? (
        <>
          <button type="button" onClick={() => (declineRiku(), onDone())} className="h-7 shrink-0 rounded-lg px-2 text-[12px] text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11">
            Not now
          </button>
          <button type="button" onClick={() => (finishDictation(), onDone())} className="h-7 shrink-0 rounded-lg bg-[var(--accent)] px-2.5 text-[12px] font-medium text-[var(--accent-fg)] transition hover:brightness-110 touch:h-11">
            Download
          </button>
        </>
      ) : (
        <Tooltip label="Write it down" hint="On this computer. Nothing is uploaded." shortcut="↵" side="top">
          <button
            type="button"
            aria-label="Write it down"
            disabled
            onClick={() => (finishDictation(), onDone())}
            className="ml-1 flex size-8 shrink-0 items-center justify-center rounded-full bg-[var(--accent)] text-[var(--accent-fg)] transition hover:brightness-110 active:scale-[0.96] disabled:opacity-60 touch:size-11"
          >
            <Loader2 className="size-4 animate-spin" />
          </button>
        </Tooltip>
      )}
    </div>
  );
}

/** What was recorded but isn't text yet, and the way to try again. */
export function KeptRecording({ dictation }: { dictation: Extract<Dictation, { problem: string }> }) {
  const { phase, draftKey, problem } = dictation;
  const failed = phase === "failed";
  useEffect(() => {
    if (failed) return;
    const timer = window.setTimeout(dropDictation, REGRET_MS);
    return () => window.clearTimeout(timer);
  }, [failed]);
  return (
    <div role={failed ? "alert" : "status"} data-kept-recording={phase} className="nb-reveal relative flex items-center gap-2 border-b border-[var(--border)]/70 py-2 pr-2.5 pl-4 text-[12px]">
      <MicOff aria-hidden="true" className={`size-3.5 shrink-0 ${failed ? "text-[var(--warning)]" : "text-[var(--fg-muted)]"}`} />
      <p className="min-w-0 flex-1 [overflow-wrap:anywhere] text-[var(--fg)]">{failed ? problem : "Dictation discarded"}</p>
      <button type="button" onClick={() => void writeDown(draftKey)} className="h-7 shrink-0 rounded-lg bg-[var(--glass-pill)] px-2.5 font-medium text-[var(--fg)] transition hover:bg-[var(--glass-pill-hover)] touch:h-11">
        {failed ? "Try again" : "Write it down"}
      </button>
      {failed && (
        <button type="button" onClick={dropDictation} className="h-7 shrink-0 rounded-lg px-2 text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11">
          Discard
        </button>
      )}
    </div>
  );
}
