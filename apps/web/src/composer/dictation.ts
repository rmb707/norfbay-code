import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { api, errorText } from "../api";
import { typingElsewhere } from "./useFileDrop";
import { addToDraft } from "./useDraft";

/**
 * Speech to text on the computer running NB Code. A window has one microphone, so there is one dictation. It goes on
 * when another thread opens, and its text goes to the draft it was started in. What was recorded is kept until it is
 * written down or thrown away.
 */
export type Dictation =
  | { phase: "idle" }
  | { phase: "asking" | "recording" | "writing"; draftKey: string; since: number }
  /** Riku is not here yet, or a newer one is out: nothing is downloaded before the person says so. */
  | { phase: "offer" | "downloading"; draftKey: string; since: number; bytes: number; newer: boolean }
  | { phase: "failed" | "dropped"; draftKey: string; problem: string };

const RECORDING_TYPES = ["audio/webm;codecs=opus", "audio/mp4"];
/** Plenty for speech, and an hour of it still fits in one request. */
const BITS_PER_SECOND = 32_000;
/** Anything smaller is a tap, not speech. */
const SMALLEST_RECORDING = 256;
const SPEECH_RATE = 16_000;
/** About ten minutes of speech. The daemon takes 28 MB, and base64 adds a third. */
const LARGEST_WAV = 20_000_000;
/** From here on, what was thrown away can be brought back. */
const WORTH_KEEPING_MS = 5000;
/** Without a recognizer on this computer, stop waiting for the update list after 3 seconds. */
const RIKU_CHECK_TIMEOUT_MS = 3000;

export interface TranscriptionBurst {
  id: number;
  draftKey: string;
  text: string;
  at: number;
}

let now: Dictation = { phase: "idle" };
let lastBurst: TranscriptionBurst | null = null;
const listeners = new Set<() => void>();
const burstListeners = new Set<() => void>();
let burstSeq = 0;
/** Goes up with every start and every cancel, so that a late answer of an earlier one is ignored. */
let round = 0;
let recorder: MediaRecorder | null = null;
let recording: Blob | null = null;
let request: AbortController | null = null;
let analyser: AnalyserNode | null = null;
/** Whether a speech recognizer is already installed on this computer, once known. */
let hasRecognizer: boolean | null = null;
/** A newer Riku found in the background while dictating, offered at the next start. */
let cachedOffer: { installed: number | null; other: boolean; offer: { version: number; bytes: number } } | null = null;
let checkingInBackground = false;

function set(next: Dictation) {
  now = next;
  if (next.phase === "idle") recording = null;
  listeners.forEach((listener) => listener());
}

/** How loud it is right now, from 0 to 1. */
export function loudness(): number {
  if (!analyser) return 0;
  const wave = new Uint8Array(analyser.fftSize);
  analyser.getByteTimeDomainData(wave);
  const power = wave.reduce((sum, value) => sum + ((value - 128) / 128) ** 2, 0) / wave.length;
  return Math.min(1, Math.sqrt(power) * 4);
}

/** Normalized low-to-high vocal frequency bands (0..1) for the Riku wave mound. */
export function spectrum(bins = 24): number[] {
  const count = Math.max(4, Math.min(64, Math.floor(bins)));
  const out = new Array<number>(count).fill(0);
  if (!analyser) return out;
  const freq = new Uint8Array(analyser.frequencyBinCount);
  analyser.getByteFrequencyData(freq);
  // Speech energy lives mostly in the lower 45% of Nyquist bins (0..~10 kHz).
  const usable = Math.max(count, Math.floor(freq.length * 0.45));
  const step = Math.max(1, Math.floor(usable / count));
  let peak = 0;
  for (let i = 0; i < count; i++) {
    let sum = 0;
    const start = i * step;
    const end = Math.min(freq.length, start + step);
    for (let j = start; j < end; j++) sum += freq[j] ?? 0;
    const val = Math.min(1, (sum / Math.max(1, end - start) / 255) * 1.45);
    out[i] = val;
    if (val > peak) peak = val;
  }
  // If FFT is quiet or synthesized with a pure tone, blend in real time-domain loudness.
  const amp = loudness();
  if (amp > 0.01 && peak < amp * 0.5) {
    for (let i = 0; i < count; i++) {
      const u = (i / (count - 1)) * 2 - 1;
      const bell = Math.exp(-u * u * 2.4);
      out[i] = Math.max(out[i] ?? 0, Math.min(1, amp * (0.45 + 0.55 * bell)));
    }
  }
  return out;
}

function listenTo(stream: MediaStream): () => void {
  try {
    // Only to measure. It must work without speakers, and leave them alone.
    const audio = new AudioContext({ sinkId: { type: "none" } } as AudioContextOptions);
    const mine = (analyser = audio.createAnalyser());
    audio.createMediaStreamSource(stream).connect(mine);
    return () => {
      if (analyser === mine) analyser = null;
      void audio.close();
    };
  } catch {
    // Recording works without the meter.
    return () => {};
  }
}

function shouldOffer(riku: { installed: number | null; other: boolean; offer: { version: number; bytes: number } | null }) {
  if (!riku.offer) return false;
  const english = navigator.language.split("-")[0] === "en";
  const canWithout = riku.installed !== null || riku.other;
  const declined = Number(localStorage.getItem(DECLINED));
  return (english || !riku.other) && (!canWithout || riku.offer.version !== declined);
}

function checkRikuInBackground() {
  if (checkingInBackground) return;
  checkingInBackground = true;
  void api
    .voiceRiku()
    .then((riku) => {
      hasRecognizer = riku.installed !== null || riku.other;
      cachedOffer = riku.offer ? { installed: riku.installed, other: riku.other, offer: riku.offer } : null;
    })
    .catch(() => {})
    .finally(() => {
      checkingInBackground = false;
    });
}

export async function startDictation(draftKey: string, notify: (message: string) => void) {
  if ("since" in now) return;
  if (!navigator.mediaDevices?.getUserMedia || typeof MediaRecorder === "undefined") {
    return notify("This browser can't record here. Open NB Code over HTTPS or on this computer.");
  }
  const mine = ++round;
  // Offer a newer Riku already discovered by a previous background check without waiting on the network.
  if (cachedOffer) {
    const ready = cachedOffer;
    cachedOffer = null;
    if (shouldOffer(ready)) {
      const canWithout = ready.installed !== null || ready.other;
      pending = { version: ready.offer.version, canWithout, notify };
      return set({ phase: "offer", draftKey, since: Date.now(), bytes: ready.offer.bytes, newer: ready.installed !== null });
    }
  }
  // With a recognizer already on this computer, start recording immediately and check for updates in the background.
  if (hasRecognizer === true) {
    checkRikuInBackground();
    return await record(mine, draftKey, notify);
  }
  const controller = new AbortController();
  request = controller;
  set({ phase: "asking", draftKey, since: Date.now() });
  let timedOut = false;
  const timer = window.setTimeout(() => {
    timedOut = true;
    controller.abort();
  }, RIKU_CHECK_TIMEOUT_MS);
  let riku: Awaited<ReturnType<typeof api.voiceRiku>> | null = null;
  try {
    riku = await api.voiceRiku(controller.signal);
  } catch {
    riku = null;
  } finally {
    window.clearTimeout(timer);
  }
  if (mine !== round) return;
  if (timedOut) {
    set({ phase: "idle" });
    return notify("Could not check for Riku in time. Check your internet connection and try again.");
  }
  if (riku) {
    const canWithout = riku.installed !== null || riku.other;
    hasRecognizer = canWithout;
    if (riku.offer && shouldOffer(riku)) {
      pending = { version: riku.offer.version, canWithout, notify };
      return set({ phase: "offer", draftKey, since: Date.now(), bytes: riku.offer.bytes, newer: riku.installed !== null });
    }
    if (!canWithout) {
      set({ phase: "idle" });
      return notify(riku.problem ?? "Dictation needs a speech recognizer on this computer.");
    }
  } else if (hasRecognizer === false) {
    set({ phase: "idle" });
    return notify("Dictation needs a speech recognizer on this computer. Check your connection and try again.");
  }
  await record(mine, draftKey, notify);
}

async function record(mine: number, draftKey: string, notify: (message: string) => void) {
  set({ phase: "asking", draftKey, since: Date.now() });
  let stream: MediaStream;
  try {
    stream = await navigator.mediaDevices.getUserMedia({ audio: true });
  } catch (error) {
    if (mine !== round) return;
    set({ phase: "idle" });
    const missing = error instanceof DOMException && error.name === "NotFoundError";
    return notify(missing ? "No microphone was found." : "NB Code can't use the microphone. Allow it in your browser or system settings.");
  }
  const release = () => stream.getTracks().forEach((track) => track.stop());
  if (mine !== round) return release();
  const mimeType = RECORDING_TYPES.find((type) => MediaRecorder.isTypeSupported(type));
  const rec = new MediaRecorder(stream, { mimeType, audioBitsPerSecond: BITS_PER_SECOND });
  const chunks: Blob[] = [];
  const stopListening = listenTo(stream);
  const since = Date.now();
  rec.ondataavailable = (e) => chunks.push(e.data);
  // Also comes when the microphone is unplugged.
  rec.onstop = () => {
    release();
    stopListening();
    if (recorder === rec) recorder = null;
    const audio = new Blob(chunks, { type: rec.mimeType || "audio/webm" });
    const dropped = mine !== round;
    if (audio.size < SMALLEST_RECORDING || (dropped && (now.phase !== "idle" || Date.now() - since < WORTH_KEEPING_MS))) {
      if (!dropped) set({ phase: "idle" });
      return;
    }
    recording = audio;
    if (dropped) set({ phase: "dropped", draftKey, problem: "" });
    else void writeDown(draftKey);
  };
  recorder = rec;
  rec.start();
  set({ phase: "recording", draftKey, since });
}

export function finishDictation() {
  if (now.phase === "offer") void downloadRiku();
  else recorder?.stop();
}

/** The answer to the offer is kept here, so that it is asked once for each version. */
const DECLINED = "nb.riku.declined";
/** What to do after the person has answered the offer. */
let pending: { version: number; canWithout: boolean; notify: (message: string) => void } | null = null;

export async function downloadRiku() {
  if (now.phase !== "offer" || !pending) return;
  const { draftKey, bytes, newer } = now;
  const { notify, canWithout } = pending;
  const mine = ++round;
  request = new AbortController();
  set({ phase: "downloading", draftKey, since: Date.now(), bytes, newer });
  try {
    await api.voiceRikuDownload(request.signal);
    hasRecognizer = true;
    cachedOffer = null;
  } catch (error) {
    if (mine !== round) return;
    notify(errorText(error));
    if (!canWithout) return set({ phase: "idle" });
  }
  if (mine === round) await record(mine, draftKey, notify);
}

/** Goes on with what is already on this computer. */
export function declineRiku() {
  if (now.phase !== "offer" || !pending) return;
  const { draftKey } = now;
  const { notify, canWithout, version } = pending;
  cachedOffer = null;
  // Someone without any recognizer is offered it again at the next try.
  if (!canWithout) return set({ phase: "idle" });
  localStorage.setItem(DECLINED, String(version));
  void record(++round, draftKey, notify);
}

/** Stops recording or writing down. For a moment, what was said can still be brought back. */
export function dropDictation() {
  round++;
  request?.abort();
  set(now.phase === "writing" && recording ? { phase: "dropped", draftKey: now.draftKey, problem: "" } : { phase: "idle" });
  recorder?.stop();
}

/**
 * The recording as 16 kHz mono WAV, which every recognizer reads without another program.
 * As it was recorded when this browser can't decode it, or when WAV would be too large to send.
 */
async function plainSound(audio: Blob): Promise<Blob> {
  try {
    const decoder = new OfflineAudioContext(1, 1, SPEECH_RATE);
    const sound = await decoder.decodeAudioData(await audio.arrayBuffer());
    if (sound.length * 2 > LARGEST_WAV) return audio;
    const mixer = new OfflineAudioContext(1, sound.length, SPEECH_RATE);
    const source = mixer.createBufferSource();
    source.buffer = sound;
    source.connect(mixer.destination);
    source.start();
    const samples = (await mixer.startRendering()).getChannelData(0);
    return wav(samples);
  } catch {
    return audio;
  }
}

function wav(samples: Float32Array): Blob {
  const file = new DataView(new ArrayBuffer(44 + samples.length * 2));
  const name = (at: number, text: string) => [...text].forEach((c, i) => file.setUint8(at + i, c.charCodeAt(0)));
  name(0, "RIFF");
  file.setUint32(4, 36 + samples.length * 2, true);
  name(8, "WAVEfmt ");
  file.setUint32(16, 16, true); // the size of this header
  file.setUint16(20, 1, true); // plain samples
  file.setUint16(22, 1, true); // one channel
  file.setUint32(24, SPEECH_RATE, true);
  file.setUint32(28, SPEECH_RATE * 2, true);
  file.setUint16(32, 2, true);
  file.setUint16(34, 16, true);
  name(36, "data");
  file.setUint32(40, samples.length * 2, true);
  samples.forEach((sample, i) => file.setInt16(44 + i * 2, Math.max(-1, Math.min(1, sample)) * 0x7fff, true));
  return new Blob([file], { type: "audio/wav" });
}

/** Writes down what was recorded, again if need be. */
export async function writeDown(draftKey: string) {
  const audio = recording;
  if (!audio) return;
  const mine = ++round;
  request = new AbortController();
  set({ phase: "writing", draftKey, since: Date.now() });
  try {
    const sent = await plainSound(audio);
    const audio_base64 = await new Promise<string>((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(String(reader.result));
      reader.onerror = () => reject(new Error("the recording couldn't be read"));
      reader.readAsDataURL(sent);
    });
    // Riku writes English. The daemon is told when the person's language is another one.
    const spoken = navigator.language.split("-")[0];
    const language = spoken === "en" ? undefined : spoken;
    const text = (await api.voiceTranscribe({ audio_base64, mime_type: sent.type, language }, request.signal)).text?.trim();
    if (mine !== round) return;
    if (text) {
      addToDraft(draftKey, { text });
      lastBurst = { id: ++burstSeq, draftKey, text, at: Date.now() };
      burstListeners.forEach((listener) => listener());
      set({ phase: "idle" });
    } else set({ phase: "failed", draftKey, problem: "No speech was heard." });
  } catch (error) {
    if (mine === round) set({ phase: "failed", draftKey, problem: `Your recording couldn't be written down. ${errorText(error)}` });
  }
}

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};

export function useDictation(): Dictation {
  return useSyncExternalStore(subscribe, () => now);
}

const subscribeBurst = (listener: () => void) => {
  burstListeners.add(listener);
  return () => void burstListeners.delete(listener);
};

/** Latest completed Riku transcription for the word-materialization particle arc. */
export function useLastTranscription(): TranscriptionBurst | null {
  return useSyncExternalStore(subscribeBurst, () => lastBurst);
}

/** ⌘⇧D starts to dictate, and writes down what was said. */
export function useDictateKey(can: boolean, dictate: () => void) {
  const latest = useRef(dictate);
  latest.current = dictate;
  useEffect(() => {
    if (!can) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key.toLowerCase() !== "d" || !(e.metaKey || e.ctrlKey) || !e.shiftKey || e.altKey || e.defaultPrevented) return;
      e.preventDefault();
      const elsewhere = typingElsewhere(e.target, null) && !(e.target as Element).closest("[data-composer-shell]");
      if (!e.repeat && !elsewhere && !document.querySelector("[role='dialog'][aria-modal='true']")) latest.current();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [can]);
}

/** Whether this computer can write speech down. */
export function useCanDictate(): boolean {
  const [can, setCan] = useState(false);
  useEffect(() => {
    void api
      .voiceStatus()
      .then((status) => {
        if (typeof status.has_recognizer === "boolean") hasRecognizer = status.has_recognizer;
        setCan(status.stt_ready);
      })
      .catch(() => {});
  }, []);
  return can;
}
