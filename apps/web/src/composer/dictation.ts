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

export interface AudioInputDevice {
  deviceId: string;
  label: string;
}

export interface DictationInputState {
  activeDeviceId: string | null;
  activeDeviceLabel: string;
  devices: AudioInputDevice[];
  heardAudio: boolean;
  silentWarning: boolean;
}

const RECORDING_TYPES = ["audio/webm;codecs=opus", "audio/mp4"];
/** Plenty for speech, and an hour of it still fits in one request. */
const BITS_PER_SECOND = 32_000;
/** Flush chunks continuously so WebKit/WKWebView never drops short recordings on stop. */
const CHUNK_TIMESLICE_MS = 250;
/** Anything smaller is a tap, not speech. */
const SMALLEST_RECORDING = 256;
export const SPEECH_RATE = 16_000;
/** About ten minutes of speech. The daemon takes 28 MB, and base64 adds a third. */
const LARGEST_WAV = 20_000_000;
const MAX_PCM_SAMPLES = LARGEST_WAV / 2;
/** Minimum PCM fallback length (~0.2s at 16 kHz) to count as a real capture when MediaRecorder drops data. */
const MIN_PCM_SAMPLES = Math.floor(SPEECH_RATE * 0.2);
/** From here on, what was thrown away can be brought back. */
const WORTH_KEEPING_MS = 5000;
/** Without a recognizer on this computer, stop waiting for the update list after 3 seconds. */
const RIKU_CHECK_TIMEOUT_MS = 3000;
/** Warn in the dictation bar when a mic has delivered zero usable signal after 2.2 s. */
const SILENT_WARNING_MS = 2200;
/** Loudness threshold that confirms real audio is hitting the microphone. */
const AUDIBLE_THRESHOLD = 0.015;
/** Persisted preferred microphone so multi-mic setups pick up the right input automatically. */
export const PREFERRED_MIC_STORAGE_KEY = "nb.dictation.mic";

export interface TranscriptionBurst {
  id: number;
  draftKey: string;
  text: string;
  at: number;
}

interface KeptCapture {
  blob: Blob;
  pcmFallback: Float32Array | null;
}

const EMPTY_INPUT: DictationInputState = {
  activeDeviceId: null,
  activeDeviceLabel: "",
  devices: [],
  heardAudio: false,
  silentWarning: false,
};

let now: Dictation = { phase: "idle" };
let inputState: DictationInputState = EMPTY_INPUT;
let lastBurst: TranscriptionBurst | null = null;
const listeners = new Set<() => void>();
const inputListeners = new Set<() => void>();
const burstListeners = new Set<() => void>();
let burstSeq = 0;
/** Goes up with every start and every cancel, so that a late answer of an earlier one is ignored. */
let round = 0;
let recorder: MediaRecorder | null = null;
let activeNotify: ((message: string) => void) | null = null;
let recording: KeptCapture | null = null;
let request: AbortController | null = null;
let analyser: AnalyserNode | null = null;
/** Live PCM loudness fallback from active channels (covers multi-channel USB audio interfaces). */
let livePcmLevel = 0;
let silentTimer: number | null = null;
/** Whether a speech recognizer is already installed on this computer, once known. */
let hasRecognizer: boolean | null = null;
/** A newer Riku found in the background while dictating, offered at the next start. */
let cachedOffer: { installed: number | null; other: boolean; offer: { version: number; bytes: number } } | null = null;
let checkingInBackground = false;

function set(next: Dictation) {
  now = next;
  if (next.phase === "idle") recording = null;
  if (next.phase !== "recording") clearSilentTimer();
  listeners.forEach((listener) => listener());
}

function setInput(patch: Partial<DictationInputState>) {
  inputState = { ...inputState, ...patch };
  inputListeners.forEach((listener) => listener());
}

function clearSilentTimer() {
  if (silentTimer !== null) {
    window.clearTimeout(silentTimer);
    silentTimer = null;
  }
}

function readPreferredMic(): string | null {
  try {
    const id = localStorage.getItem(PREFERRED_MIC_STORAGE_KEY)?.trim();
    return id ? id : null;
  } catch {
    return null;
  }
}

function savePreferredMic(deviceId: string | null) {
  try {
    if (deviceId) localStorage.setItem(PREFERRED_MIC_STORAGE_KEY, deviceId);
    else localStorage.removeItem(PREFERRED_MIC_STORAGE_KEY);
  } catch {
    // Storage optional
  }
}

/** Build audio constraints that prefer the saved microphone without failing if it was unplugged. */
export function chooseAudioConstraints(savedDeviceId: string | null): MediaTrackConstraints {
  const base: MediaTrackConstraints = {
    autoGainControl: true,
    echoCancellation: false,
    noiseSuppression: false,
  };
  if (savedDeviceId) base.deviceId = { ideal: savedDeviceId };
  return base;
}

/**
 * Pick the active microphone channel from multi-channel audio (e.g. 10-channel USB interfaces where
 * channels 2..10 are silent and standard downmixing would attenuate speech into silence).
 */
export function extractActiveChannel(channels: Float32Array[]): Float32Array {
  if (channels.length === 0) return new Float32Array(0);
  if (channels.length === 1) return channels[0]!;
  const length = channels[0]!.length;
  let bestIdx = 0;
  let bestPower = -1;
  const powers = new Float64Array(channels.length);
  for (let c = 0; c < channels.length; c++) {
    const ch = channels[c]!;
    let sum = 0;
    for (let i = 0; i < ch.length; i++) sum += ch[i]! * ch[i]!;
    const power = sum / Math.max(1, ch.length);
    powers[c] = power;
    if (power > bestPower) {
      bestPower = power;
      bestIdx = c;
    }
  }
  if (bestPower <= 1e-10) return channels[0]!;
  // If 2 channels are genuinely balanced stereo, average them; otherwise keep the loudest active channel intact.
  const activeIndices: number[] = [];
  for (let c = 0; c < channels.length; c++) {
    if (powers[c]! >= bestPower * 0.25) activeIndices.push(c);
  }
  if (activeIndices.length === 1) return channels[bestIdx]!;
  const out = new Float32Array(length);
  const inv = 1 / activeIndices.length;
  for (let i = 0; i < length; i++) {
    let sum = 0;
    for (const idx of activeIndices) sum += channels[idx]![i] ?? 0;
    out[i] = sum * inv;
  }
  return out;
}

/** Resample mono Float32 PCM to target speech rate (16 kHz) with linear interpolation. */
export function downsampleToSpeechRate(input: Float32Array, fromRate: number, toRate = SPEECH_RATE): Float32Array {
  if (input.length === 0 || !Number.isFinite(fromRate) || fromRate <= 0) return new Float32Array(0);
  if (Math.abs(fromRate - toRate) < 1) return input.slice();
  const ratio = fromRate / toRate;
  const outLength = Math.max(1, Math.round(input.length / ratio));
  const out = new Float32Array(outLength);
  for (let i = 0; i < outLength; i++) {
    const pos = i * ratio;
    const lo = Math.floor(pos);
    const hi = Math.min(input.length - 1, lo + 1);
    const frac = pos - lo;
    out[i] = (input[lo] ?? 0) * (1 - frac) + (input[hi] ?? 0) * frac;
  }
  return out;
}

function concatFloat32(chunks: Float32Array[], totalLength: number): Float32Array {
  const out = new Float32Array(totalLength);
  let offset = 0;
  for (const chunk of chunks) {
    const take = Math.min(chunk.length, totalLength - offset);
    if (take <= 0) break;
    out.set(chunk.subarray(0, take), offset);
    offset += take;
  }
  return out;
}

function samplePeak(samples: Float32Array): number {
  let peak = 0;
  for (let i = 0; i < samples.length; i++) {
    const abs = Math.abs(samples[i]!);
    if (abs > peak) peak = abs;
  }
  return peak;
}

function markHeardIfAudible(level: number) {
  if (level >= AUDIBLE_THRESHOLD && !inputState.heardAudio && now.phase === "recording") {
    clearSilentTimer();
    setInput({ heardAudio: true, silentWarning: false });
  }
}

/** How loud it is right now, from 0 to 1. */
export function loudness(): number {
  let level = livePcmLevel;
  if (analyser) {
    const wave = new Uint8Array(analyser.fftSize);
    analyser.getByteTimeDomainData(wave);
    const power = wave.reduce((sum, value) => sum + ((value - 128) / 128) ** 2, 0) / wave.length;
    level = Math.max(level, Math.min(1, Math.sqrt(power) * 4));
  }
  markHeardIfAudible(level);
  return level;
}

/** Normalized low-to-high vocal frequency bands (0..1) for the live voice bar. */
export function spectrum(bins = 24): number[] {
  const count = Math.max(4, Math.min(64, Math.floor(bins)));
  const out = new Array<number>(count).fill(0);
  const amp = loudness();
  if (!analyser) {
    if (amp > 0.01) {
      for (let i = 0; i < count; i++) {
        const u = (i / (count - 1)) * 2 - 1;
        const bell = Math.exp(-u * u * 2.2);
        out[i] = Math.min(1, amp * (0.4 + 0.6 * bell));
      }
    }
    return out;
  }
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
  if (amp > 0.01 && peak < amp * 0.5) {
    for (let i = 0; i < count; i++) {
      const u = (i / (count - 1)) * 2 - 1;
      const bell = Math.exp(-u * u * 2.4);
      out[i] = Math.max(out[i] ?? 0, Math.min(1, amp * (0.45 + 0.55 * bell)));
    }
  }
  return out;
}

/**
 * Create an AudioContext for metering & PCM backup across Chromium, Safari, and macOS WKWebView.
 * Never connects audible signal to speakers; falls back cleanly when `sinkId` is unsupported.
 */
export function createMeterAudioContext(
  ctor: typeof AudioContext | undefined = typeof window !== "undefined"
    ? window.AudioContext || (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext
    : undefined,
): AudioContext | null {
  if (!ctor) return null;
  if (ctor.prototype && "sinkId" in ctor.prototype) {
    try {
      return new ctor({ sinkId: { type: "none" } } as AudioContextOptions);
    } catch {
      // Safari / WKWebView reject sinkId objects; fall through to standard AudioContext.
    }
  }
  try {
    return new ctor();
  } catch {
    return null;
  }
}

interface MeterSession {
  stop: () => Float32Array | null;
}

function listenTo(stream: MediaStream): MeterSession {
  const audio = createMeterAudioContext();
  if (!audio) {
    return { stop: () => null };
  }
  try {
    if (audio.state === "suspended") void audio.resume().catch(() => {});
    const source = audio.createMediaStreamSource(stream);
    const mine = (analyser = audio.createAnalyser());
    mine.fftSize = 1024;
    mine.smoothingTimeConstant = 0.65;
    source.connect(mine);

    // Parallel muted 16 kHz PCM capture so WKWebView audio/mp4 decode issues or multi-channel
    // USB interfaces never leave a user with silent or unreadable recordings.
    const pcmChunks: Float32Array[] = [];
    let pcmSamples = 0;
    let processor: ScriptProcessorNode | null = null;
    let silentSink: GainNode | null = null;
    if (typeof audio.createScriptProcessor === "function") {
      try {
        const trackChannels = stream.getAudioTracks()[0]?.getSettings?.().channelCount ?? 0;
        const inputChannels = Math.max(1, Math.min(32, trackChannels || source.channelCount || 1));
        try {
          processor = audio.createScriptProcessor(4096, inputChannels, 1);
        } catch {
          processor = audio.createScriptProcessor(4096, 1, 1);
        }
        silentSink = audio.createGain();
        silentSink.gain.value = 0;
        processor.onaudioprocess = (event) => {
          const buf = event.inputBuffer;
          if (!buf || buf.numberOfChannels === 0) return;
          const channels: Float32Array[] = [];
          for (let c = 0; c < buf.numberOfChannels; c++) channels.push(buf.getChannelData(c));
          const mono = extractActiveChannel(channels);
          let sumSq = 0;
          for (let i = 0; i < mono.length; i++) sumSq += mono[i]! * mono[i]!;
          const rms = Math.sqrt(sumSq / Math.max(1, mono.length));
          const level = Math.min(1, rms * 4.5);
          livePcmLevel = level;
          markHeardIfAudible(level);
          if (pcmSamples < MAX_PCM_SAMPLES) {
            const resampled = downsampleToSpeechRate(mono, buf.sampleRate, SPEECH_RATE);
            const room = MAX_PCM_SAMPLES - pcmSamples;
            const kept = resampled.length <= room ? resampled : resampled.subarray(0, room);
            if (kept.length > 0) {
              pcmChunks.push(kept);
              pcmSamples += kept.length;
            }
          }
        };
        source.connect(processor);
        processor.connect(silentSink);
        silentSink.connect(audio.destination);
      } catch {
        processor = null;
        silentSink = null;
      }
    }

    let stopped = false;
    return {
      stop: () => {
        if (stopped) return null;
        stopped = true;
        if (analyser === mine) analyser = null;
        livePcmLevel = 0;
        if (processor) {
          processor.onaudioprocess = null;
          try {
            processor.disconnect();
          } catch {
            // ignore
          }
        }
        if (silentSink) {
          try {
            silentSink.disconnect();
          } catch {
            // ignore
          }
        }
        try {
          source.disconnect();
        } catch {
          // ignore
        }
        void audio.close().catch(() => {});
        return pcmSamples > 0 ? concatFloat32(pcmChunks, pcmSamples) : null;
      },
    };
  } catch {
    void audio.close().catch(() => {});
    return { stop: () => null };
  }
}

async function refreshAudioInputs(stream: MediaStream, mine: number) {
  const track = stream.getAudioTracks()[0];
  const settings = typeof track?.getSettings === "function" ? track.getSettings() : undefined;
  const activeId = settings?.deviceId ?? null;
  const trackLabel = track?.label?.trim() || "";
  if (mine === round) {
    setInput({ activeDeviceId: activeId, activeDeviceLabel: trackLabel || "Default microphone" });
  }
  if (typeof navigator.mediaDevices?.enumerateDevices !== "function") return;
  try {
    const raw = await navigator.mediaDevices.enumerateDevices();
    if (mine !== round) return;
    const seen = new Set<string>();
    const devices: AudioInputDevice[] = [];
    for (const item of raw) {
      if (item.kind !== "audioinput" || !item.deviceId || seen.has(item.deviceId)) continue;
      seen.add(item.deviceId);
      devices.push({
        deviceId: item.deviceId,
        label: item.label?.trim() || `Microphone ${devices.length + 1}`,
      });
    }
    const matched = devices.find((d) => d.deviceId === activeId);
    setInput({
      devices,
      activeDeviceId: matched?.deviceId ?? activeId,
      activeDeviceLabel: matched?.label || trackLabel || devices[0]?.label || "Default microphone",
    });
  } catch {
    // Device enumeration is best-effort.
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
  activeNotify = notify;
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
    return await record(mine, draftKey, notify, readPreferredMic());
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
  await record(mine, draftKey, notify, readPreferredMic());
}

/** Switch to another microphone while dictating and remember it for next time. */
export async function switchMicrophone(deviceId: string) {
  if (now.phase !== "recording") return;
  const { draftKey } = now;
  const notify = activeNotify ?? (() => {});
  savePreferredMic(deviceId);
  const mine = ++round;
  const prev = recorder;
  recorder = null;
  if (prev && prev.state !== "inactive") {
    try {
      prev.stop();
    } catch {
      // ignore
    }
  }
  await record(mine, draftKey, notify, deviceId);
}

async function openAudioStream(preferredDeviceId: string | null): Promise<MediaStream> {
  const constraints = chooseAudioConstraints(preferredDeviceId);
  try {
    return await navigator.mediaDevices.getUserMedia({ audio: constraints });
  } catch (error) {
    // If a saved device or advanced audio constraint was rejected, fall back to plain `{ audio: true }`.
    const denied = error instanceof DOMException && (error.name === "NotAllowedError" || error.name === "PermissionDeniedError" || error.name === "NotFoundError");
    if (denied) throw error;
    return await navigator.mediaDevices.getUserMedia({ audio: true });
  }
}

async function record(mine: number, draftKey: string, notify: (message: string) => void, preferredDeviceId: string | null) {
  set({ phase: "asking", draftKey, since: Date.now() });
  setInput({ heardAudio: false, silentWarning: false });
  let stream: MediaStream;
  try {
    stream = await openAudioStream(preferredDeviceId);
  } catch (error) {
    if (mine !== round) return;
    set({ phase: "idle" });
    const missing = error instanceof DOMException && error.name === "NotFoundError";
    return notify(missing ? "No microphone was found." : "NB Code can't use the microphone. Allow it in your browser or system settings.");
  }
  const release = () => stream.getTracks().forEach((track) => track.stop());
  if (mine !== round) return release();

  const mimeType = RECORDING_TYPES.find((type) => MediaRecorder.isTypeSupported(type));
  const options: MediaRecorderOptions = {};
  if (mimeType) options.mimeType = mimeType;
  // WebKit's audio/mp4 MediaRecorder can stall or drop audio when constrained to low bitrates; keep bitrate for WebM/Opus.
  if (mimeType?.includes("webm")) options.audioBitsPerSecond = BITS_PER_SECOND;
  let rec: MediaRecorder;
  try {
    rec = new MediaRecorder(stream, options);
  } catch {
    rec = new MediaRecorder(stream);
  }

  const chunks: Blob[] = [];
  const meter = listenTo(stream);
  const since = Date.now();
  rec.ondataavailable = (e) => {
    if (e.data && e.data.size > 0) chunks.push(e.data);
  };
  // Also comes when the microphone is unplugged.
  rec.onstop = () => {
    const pcmFallback = meter.stop();
    release();
    if (recorder === rec) recorder = null;
    const audio = new Blob(chunks, { type: rec.mimeType || mimeType || "audio/webm" });
    const hasPcm = Boolean(pcmFallback && pcmFallback.length >= MIN_PCM_SAMPLES);
    const hasAudio = audio.size >= SMALLEST_RECORDING || hasPcm;
    const dropped = mine !== round;
    if (!hasAudio || (dropped && (now.phase !== "idle" || Date.now() - since < WORTH_KEEPING_MS))) {
      if (!dropped) set({ phase: "idle" });
      return;
    }
    recording = { blob: audio, pcmFallback };
    if (dropped) set({ phase: "dropped", draftKey, problem: "" });
    else void writeDown(draftKey);
  };
  recorder = rec;
  try {
    rec.start(CHUNK_TIMESLICE_MS);
  } catch {
    rec.start();
  }
  set({ phase: "recording", draftKey, since });
  clearSilentTimer();
  silentTimer = window.setTimeout(() => {
    if (mine === round && now.phase === "recording" && !inputState.heardAudio) {
      setInput({ silentWarning: true });
    }
  }, SILENT_WARNING_MS);
  void refreshAudioInputs(stream, mine);
}

export function finishDictation() {
  if (now.phase === "offer") void downloadRiku();
  else if (recorder && recorder.state !== "inactive") {
    try {
      recorder.requestData();
    } catch {
      // Some engines throw if called right before stop.
    }
    recorder.stop();
  }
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
  if (mine === round) await record(mine, draftKey, notify, readPreferredMic());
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
  void record(++round, draftKey, notify, readPreferredMic());
}

/** Stops recording or writing down. For a moment, what was said can still be brought back. */
export function dropDictation() {
  round++;
  request?.abort();
  clearSilentTimer();
  set(now.phase === "writing" && recording ? { phase: "dropped", draftKey: now.draftKey, problem: "" } : { phase: "idle" });
  if (recorder && recorder.state !== "inactive") recorder.stop();
}

/**
 * The recording as 16 kHz mono WAV, which every recognizer reads without another program.
 * Uses decoded duration (not raw sample count) so 48 kHz WebKit audio isn't padded with 2x trailing silence,
 * selects active channels on multi-channel USB interfaces, and falls back to live captured PCM when needed.
 */
async function plainSound(capture: KeptCapture): Promise<Blob> {
  const { blob, pcmFallback } = capture;
  const pcmUsable = Boolean(pcmFallback && pcmFallback.length >= MIN_PCM_SAMPLES && samplePeak(pcmFallback) >= 0.001);
  if (blob.size >= SMALLEST_RECORDING) {
    try {
      const decoder = new OfflineAudioContext(1, 1, SPEECH_RATE);
      const sound = await decoder.decodeAudioData(await blob.arrayBuffer());
      const targetFrames = Math.max(1, Math.ceil(sound.duration * SPEECH_RATE));
      if (targetFrames * 2 > LARGEST_WAV) return blob;
      let samples: Float32Array;
      if (sound.numberOfChannels > 1) {
        const channels: Float32Array[] = [];
        for (let c = 0; c < sound.numberOfChannels; c++) channels.push(sound.getChannelData(c));
        const active = extractActiveChannel(channels);
        samples = downsampleToSpeechRate(active, sound.sampleRate, SPEECH_RATE);
      } else if (Math.abs(sound.sampleRate - SPEECH_RATE) < 1) {
        samples = sound.getChannelData(0);
      } else {
        const mixer = new OfflineAudioContext(1, targetFrames, SPEECH_RATE);
        const source = mixer.createBufferSource();
        source.buffer = sound;
        source.connect(mixer.destination);
        source.start();
        samples = (await mixer.startRendering()).getChannelData(0);
      }
      if (samplePeak(samples) >= 0.0005 || !pcmUsable) {
        return encodeWav16k(samples);
      }
    } catch {
      // Fall through to live PCM WAV fallback if available.
    }
  }
  if (pcmFallback && pcmFallback.length >= MIN_PCM_SAMPLES) {
    return encodeWav16k(pcmFallback);
  }
  return blob;
}

export function encodeWav16k(samples: Float32Array): Blob {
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
  const capture = recording;
  if (!capture) return;
  const mine = ++round;
  request = new AbortController();
  set({ phase: "writing", draftKey, since: Date.now() });
  try {
    const sent = await plainSound(capture);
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

const subscribeInput = (listener: () => void) => {
  inputListeners.add(listener);
  return () => void inputListeners.delete(listener);
};

/** Live microphone input status & device list for the dictation bar. */
export function useDictationInput(): DictationInputState {
  return useSyncExternalStore(subscribeInput, () => inputState);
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
