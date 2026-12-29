import { useEffect, useRef, useState } from "react";
import { Check, ChevronDown, Loader2, Mic, MicOff, X } from "lucide-react";
import { Tooltip } from "../components/Tooltip";
import {
  declineRiku,
  dropDictation,
  finishDictation,
  switchMicrophone,
  useDictationInput,
  writeDown,
  type Dictation,
} from "./dictation";
import { RikuWaveMound } from "./RikuVoiceCanvas";

/** How long a recording that was thrown away can be brought back. */
const REGRET_MS = 10_000;

const clock = (ms: number) => `${Math.floor(ms / 60_000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, "0")}`;

function shortMicName(label: string): string {
  const cleaned = label.replace(/\s*\([^)]*\)\s*$/, "").trim();
  if (!cleaned || /MediaStreamAudio/i.test(cleaned)) return "Listening";
  if (cleaned.length <= 22) return cleaned;
  return `${cleaned.slice(0, 20)}…`;
}

function Clock({ since }: { since: number }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(timer);
  }, []);
  return (
    <div className="shrink-0 text-[12px] font-medium text-[var(--fg-muted)] tabular-nums">
      {clock(Math.max(0, now - since))}
    </div>
  );
}

/** Stands where the buttons of the message box are while someone speaks. */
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
  const input = useDictationInput();
  const [micMenuOpen, setMicMenuOpen] = useState(false);
  const micMenuRef = useRef<HTMLDivElement>(null);
  const latest = useRef(onDone);
  latest.current = onDone;

  useEffect(() => {
    if (!listening) setMicMenuOpen(false);
  }, [listening]);

  useEffect(() => {
    if (!micMenuOpen) return;
    const onPointerDown = (e: PointerEvent) => {
      if (!micMenuRef.current?.contains(e.target as Node)) setMicMenuOpen(false);
    };
    window.addEventListener("pointerdown", onPointerDown);
    return () => window.removeEventListener("pointerdown", onPointerDown);
  }, [micMenuOpen]);

  useEffect(() => {
    // Before anything else: here Escape doesn't stop the agent, and Return finishes dictation without sending.
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey || e.shiftKey || e.isComposing) return;
      const target = e.target instanceof Element ? e.target : document.body;
      if (target !== document.body && !target.closest("[data-composer-shell]")) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        if (micMenuOpen) {
          setMicMenuOpen(false);
          return;
        }
        dropDictation();
        latest.current();
        return;
      }
      if (e.key === "Enter" && !micMenuOpen && !target.closest("[data-dictation-keep-enter]")) {
        e.preventDefault();
        e.stopPropagation();
        finishDictation();
        latest.current();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [micMenuOpen]);

  if (activeStage) {
    const canPickMic = listening && input.devices.length > 1;
    const borderTone = listening
      ? input.silentWarning
        ? "border-[var(--warning)]/55 bg-[var(--surface-elevated)]"
        : input.heardAudio
          ? "border-[var(--accent)]/45 bg-[var(--surface-elevated)]"
          : "border-[var(--border)] bg-[var(--surface-elevated)]/90"
      : "border-[var(--border)] bg-[var(--surface-elevated)]/90";

    const statusText = writing
      ? "Writing it down"
      : input.silentWarning
        ? "No mic input"
        : "Listening";

    return (
      <div
        data-dictation={phase}
        role="group"
        aria-label="Dictation"
        className="nb-reveal relative px-2.5 pb-2.5 pt-0.5"
      >
        <div
          className={`relative flex min-h-[44px] items-center gap-2 rounded-2xl border px-2 py-1.5 transition-colors touch:min-h-[54px] ${borderTone}`}
        >
          <Tooltip label="Discard" shortcut="Esc" side="top">
            <button
              type="button"
              data-dictation-keep-enter="true"
              aria-label="Discard the dictation"
              onClick={() => (dropDictation(), onDone())}
              className="nb-composer-icon shrink-0"
            >
              <X className="size-4" />
            </button>
          </Tooltip>

          <div ref={micMenuRef} className="relative flex shrink-0 items-center">
            {canPickMic ? (
              <button
                type="button"
                data-dictation-keep-enter="true"
                data-dictation-mic-picker="true"
                aria-expanded={micMenuOpen}
                aria-label={`Microphone: ${input.activeDeviceLabel || "Default"}. Switch microphone`}
                onClick={() => setMicMenuOpen((open) => !open)}
                className={`inline-flex h-7 max-w-[175px] items-center gap-1.5 rounded-full border px-2.5 text-[11.5px] font-medium transition ${
                  input.silentWarning
                    ? "border-[var(--warning)]/45 bg-[var(--warning)]/12 text-[var(--warning)] hover:bg-[var(--warning)]/18"
                    : "border-[var(--border)]/80 bg-[var(--surface)]/75 text-[var(--fg)] hover:bg-[var(--surface-hover)]"
                }`}
              >
                <span
                  aria-hidden="true"
                  className={`size-2 shrink-0 rounded-full ${
                    input.silentWarning
                      ? "bg-[var(--warning)]"
                      : input.heardAudio
                        ? "bg-[var(--accent)] shadow-[0_0_8px_var(--accent-glow)]"
                        : "bg-[var(--accent)]/75 animate-pulse"
                  }`}
                />
                <span role="status" className="truncate">
                  {input.silentWarning ? "No audio · Switch mic" : shortMicName(input.activeDeviceLabel || "Listening")}
                </span>
                <ChevronDown className="size-3 shrink-0 opacity-70" />
              </button>
            ) : (
              <div className="inline-flex h-7 items-center gap-1.5 px-1.5 text-[12px] font-medium text-[var(--fg)]">
                {writing ? (
                  <Loader2 aria-hidden="true" className="size-3.5 shrink-0 animate-spin text-[var(--accent)]" />
                ) : (
                  <span
                    aria-hidden="true"
                    className={`size-2 shrink-0 rounded-full ${
                      input.silentWarning
                        ? "bg-[var(--warning)]"
                        : input.heardAudio
                          ? "bg-[var(--accent)] shadow-[0_0_8px_var(--accent-glow)]"
                          : "bg-[var(--accent)]/75 animate-pulse"
                    }`}
                  />
                )}
                <span role="status" className={input.silentWarning ? "text-[var(--warning)]" : "text-[var(--fg-muted)]"}>
                  {statusText}
                </span>
              </div>
            )}

            {micMenuOpen && canPickMic && (
              <div
                role="menu"
                aria-label="Choose microphone"
                className="nb-pop absolute bottom-full left-0 z-30 mb-2 w-64 max-w-[80vw] overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface-modal,var(--surface-elevated))] p-1 shadow-xl"
              >
                <div className="px-2.5 py-1 text-[10.5px] font-medium tracking-wide text-[var(--fg-subtle)] uppercase">
                  Microphone
                </div>
                {input.devices.map((device) => {
                  const selected = device.deviceId === input.activeDeviceId;
                  return (
                    <button
                      key={device.deviceId}
                      type="button"
                      role="menuitemradio"
                      aria-checked={selected}
                      data-dictation-keep-enter="true"
                      onClick={() => {
                        setMicMenuOpen(false);
                        void switchMicrophone(device.deviceId);
                      }}
                      className={`flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-[12px] transition ${
                        selected
                          ? "bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
                          : "text-[var(--fg)] hover:bg-[var(--surface-hover)]"
                      }`}
                    >
                      <Mic className="size-3.5 shrink-0 opacity-75" />
                      <span className="min-w-0 flex-1 truncate">{device.label}</span>
                      {selected && <Check className="size-3.5 shrink-0" />}
                    </button>
                  );
                })}
              </div>
            )}
          </div>

          <div className="flex min-w-0 flex-1 items-center px-1">
            <RikuWaveMound phase={listening ? "recording" : "writing"} />
          </div>

          <div className="flex shrink-0 items-center gap-2">
            {listening && elsewhere && (
              <span className="hidden shrink-0 text-[11.5px] text-[var(--fg-muted)] sm:inline">For the thread you came from</span>
            )}
            {listening && <Clock since={since} />}
            <Tooltip label="Write it down" hint="On this computer. Nothing is uploaded." shortcut="↵" side="top">
              <button
                type="button"
                aria-label="Write it down"
                disabled={!listening}
                onClick={() => (finishDictation(), onDone())}
                className="flex size-8 shrink-0 items-center justify-center rounded-full bg-[var(--accent)] text-[var(--accent-fg)] shadow-[0_4px_14px_-3px_var(--accent-glow)] transition hover:brightness-110 active:scale-[0.95] disabled:opacity-60 touch:size-11"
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
    <div data-dictation={phase} role="group" aria-label="Dictation" className="nb-reveal relative px-2.5 pb-2.5 pt-0.5">
      <div className="relative flex min-h-[44px] items-center gap-2 rounded-2xl border border-[var(--border)] bg-[var(--surface-elevated)]/90 px-2 py-1.5 touch:min-h-[54px]">
        <Tooltip label="Discard" shortcut="Esc" side="top">
          <button
            type="button"
            data-dictation-keep-enter="true"
            aria-label="Discard the dictation"
            onClick={() => (dropDictation(), onDone())}
            className="nb-composer-icon shrink-0"
          >
            <X className="size-4" />
          </button>
        </Tooltip>
        <p role="status" className={`min-w-0 flex-1 text-[12.5px] ${offering ? "text-[var(--fg)]" : "nb-shimmer-text truncate"}`}>
          {offering
            ? newer
              ? `A newer Riku is out. Download ${size}?`
              : `Riku writes English on this computer. Download ${size}?`
            : phase === "asking"
              ? "Opening microphone…"
              : `Downloading Riku, ${size}`}
        </p>
        {offering ? (
          <>
            <button
              type="button"
              data-dictation-keep-enter="true"
              onClick={() => (declineRiku(), onDone())}
              className="h-7 shrink-0 rounded-lg px-2 text-[12px] text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11"
            >
              Not now
            </button>
            <button
              type="button"
              data-dictation-keep-enter="true"
              onClick={() => (finishDictation(), onDone())}
              className="h-7 shrink-0 rounded-lg bg-[var(--accent)] px-2.5 text-[12px] font-medium text-[var(--accent-fg)] transition hover:brightness-110 touch:h-11"
            >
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
