import { useSyncExternalStore } from "react";
import { Loader2, Square, Volume2 } from "lucide-react";
import { api, errorText } from "../api";
import { speechParts } from "../speech";

interface Readback {
  /** The message being read. */
  id: string | null;
  status: "idle" | "loading" | "playing";
  rate: number;
}

const RATES = [1, 1.25, 1.5];
const RATE_KEY = "nb-code-tts-rate";

function savedRate(): number {
  try {
    const rate = Number(localStorage.getItem(RATE_KEY));
    return RATES.includes(rate) ? rate : 1;
  } catch {
    return 1;
  }
}

let state: Readback = { id: null, status: "idle", rate: savedRate() };
let run: AbortController | null = null;
let audio: HTMLAudioElement | null = null;
const listeners = new Set<() => void>();

function update(change: Partial<Readback>) {
  state = { ...state, ...change };
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => void listeners.delete(listener);
}

export function stopVoiceReadback() {
  run?.abort();
  run = null;
  audio?.pause();
  audio = null;
  if (state.id !== null) update({ id: null, status: "idle" });
}

function nextRate() {
  const rate = RATES[(RATES.indexOf(state.rate) + 1) % RATES.length];
  try {
    localStorage.setItem(RATE_KEY, String(rate));
  } catch {
    // Private windows may not store anything; the speed still changes for now.
  }
  if (audio) audio.playbackRate = audio.defaultPlaybackRate = rate;
  update({ rate });
}

async function synthesize(text: string, signal: AbortSignal): Promise<Blob> {
  const { audio_base64, mime_type } = await api.speak(text, signal);
  return new Blob([Uint8Array.from(atob(audio_base64), (c) => c.charCodeAt(0))], { type: mime_type });
}

/** Plays one part on `player`, until it ends or is stopped. */
function play(player: HTMLAudioElement, part: Blob, signal: AbortSignal): Promise<void> {
  const url = URL.createObjectURL(part);
  return new Promise<void>((done, fail) => {
    signal.addEventListener("abort", () => fail(signal.reason), { once: true });
    player.onended = () => done();
    player.onerror = () => fail(new Error("The audio could not be played."));
    player.src = url;
    player.playbackRate = player.defaultPlaybackRate = state.rate;
    player.play().then(() => signal.aborted || update({ status: "playing" }), fail);
  }).finally(() => URL.revokeObjectURL(url));
}

/** Reads a whole message aloud. Anything already being read stops first. */
export async function speakMessageText(id: string, markdown: string): Promise<void> {
  stopVoiceReadback();
  const parts = speechParts(markdown);
  if (parts.length === 0) throw new Error("There is nothing to read aloud in this message.");
  const mine = (run = new AbortController());
  // One player for all parts: Safari only lets one that a click started go on by itself.
  const player = (audio = new Audio());
  update({ id, status: "loading" });
  try {
    let part = synthesize(parts[0], mine.signal);
    for (let i = 0; i < parts.length; i++) {
      const ready = await part;
      mine.signal.throwIfAborted();
      if (i + 1 < parts.length) {
        part = synthesize(parts[i + 1], mine.signal);
        // It is awaited, and its error shown, once this part has been heard.
        part.catch(() => {});
      }
      await play(player, ready, mine.signal);
    }
  } catch (err) {
    if (!mine.signal.aborted) throw err;
  } finally {
    if (run === mine) stopVoiceReadback();
  }
}

const CONTROL = "inline-flex h-6 min-w-6 items-center justify-center gap-1 rounded-md transition hover:bg-[var(--surface-hover)] touch:h-11 touch:min-w-11";

/** Stays available in the phone header after the reply sheet closes. */
export function StopReading() {
  const status = useSyncExternalStore(subscribe, () => state.status);
  if (status === "idle") return null;
  return (
    <button type="button" data-voice-stop-btn="true" aria-label="Stop reading" title="Stop reading" onClick={stopVoiceReadback} className={CONTROL}>
      {status === "loading" ? <Loader2 className="h-3 w-3 motion-safe:animate-spin" /> : <Square className="h-2.5 w-2.5 fill-current" />}
    </button>
  );
}

export function VoiceReadbackButton({ messageId, text, onError }: { messageId: string; text: string; onError?: (problem: string) => void }) {
  // Only the message being read redraws when something changes.
  const reading = useSyncExternalStore(subscribe, () => (state.id === messageId ? state : null));

  if (!reading) {
    return (
      <button
        type="button"
        data-voice-listen-btn="true"
        aria-label="Read aloud"
        title="Read aloud"
        onClick={() => speakMessageText(messageId, text).catch((err: unknown) => onError?.(`Could not read this aloud: ${errorText(err)}`))}
        className={`${CONTROL} hover:text-[var(--fg)]`}
      >
        <Volume2 className="h-3 w-3" />
      </button>
    );
  }
  return (
    <span role="group" aria-label="Reading aloud" className="inline-flex items-center text-[var(--accent)]">
      <StopReading />
      <button type="button" data-voice-rate-btn="true" aria-label={`Speed ${reading.rate}×`} title="Change speed" onClick={nextRate} className={`${CONTROL} px-1 tabular-nums`}>
        {reading.rate}×
      </button>
    </span>
  );
}
