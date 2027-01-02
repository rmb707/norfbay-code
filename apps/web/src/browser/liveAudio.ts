/** Low-latency WebAudio scheduler for interleaved s16le PCM frames streamed from NB Browser (`Media.audioFrame`). */

export interface AudioFrame {
  data: string;
  sampleRate: number;
  channels: number;
  timestamp?: number;
}

export interface AudioBufferLike {
  readonly duration: number;
  copyToChannel(source: Float32Array, channelNumber: number): void;
}

export interface AudioBufferSourceNodeLike {
  buffer: AudioBufferLike | null;
  onended: (() => void) | null;
  connect(destination: GainNodeLike): void;
  disconnect?(): void;
  start(when?: number): void;
  stop(when?: number): void;
}

export interface GainNodeLike {
  readonly gain: { value: number };
  connect(destination: unknown): void;
  disconnect?(): void;
}

export interface AudioContextLike {
  readonly currentTime: number;
  readonly state: "suspended" | "running" | "closed" | string;
  readonly destination: unknown;
  createBuffer(numberOfChannels: number, length: number, sampleRate: number): AudioBufferLike;
  createBufferSource(): AudioBufferSourceNodeLike;
  createGain(): GainNodeLike;
  resume(): Promise<void>;
  suspend(): Promise<void>;
  close(): Promise<void>;
}

export interface LiveAudioOptions {
  /** Target jitter buffer lead ahead of `currentTime` in seconds. */
  targetLeadSec?: number;
  /** Minimum lead before treating playback as underrun and re-anchoring. */
  minLeadSec?: number;
  /** Maximum queued lead before dropping stale queued chunks to prevent runaway latency. */
  maxLeadSec?: number;
  /** Optional context factory for tests; defaults to `window.AudioContext`. */
  createContext?: (sampleRate: number) => AudioContextLike | null;
}

const MIN_SAMPLE_RATE = 3000;
const MAX_SAMPLE_RATE = 384000;
const DEFAULT_TARGET_LEAD_SEC = 0.06;
const DEFAULT_MIN_LEAD_SEC = 0.005;
const DEFAULT_MAX_LEAD_SEC = 0.25;

interface ScheduledChunk {
  source: AudioBufferSourceNodeLike;
  startTime: number;
  endTime: number;
}

/**
 * Decodes base64-encoded interleaved little-endian signed 16-bit PCM into per-channel Float32Arrays in `[-1, 1]`.
 * Returns `null` for empty, malformed, or insufficient input.
 */
export function decodePcmS16Le(base64: string, channels: number): Float32Array[] | null {
  if (!base64 || !Number.isInteger(channels) || channels < 1 || channels > 8) return null;
  let binary: string;
  try {
    binary = atob(base64.replace(/\s+/g, ""));
  } catch {
    return null;
  }
  const bytesPerFrame = channels * 2;
  const frames = Math.floor(binary.length / bytesPerFrame);
  if (frames === 0) return null;

  const bytes = new Uint8Array(frames * bytesPerFrame);
  for (let i = 0; i < bytes.length; i++) bytes[i] = binary.charCodeAt(i);
  const view = new DataView(bytes.buffer);
  const out = Array.from({ length: channels }, () => new Float32Array(frames));
  for (let frame = 0; frame < frames; frame++) {
    const baseOffset = frame * bytesPerFrame;
    for (let ch = 0; ch < channels; ch++) {
      out[ch][frame] = view.getInt16(baseOffset + ch * 2, true) / 32768;
    }
  }
  return out;
}

function defaultCreateContext(sampleRate: number): AudioContextLike | null {
  const scope = globalThis as typeof globalThis & { webkitAudioContext?: typeof AudioContext };
  const Ctor = scope.AudioContext ?? scope.webkitAudioContext;
  if (!Ctor) return null;
  try {
    return new Ctor({ sampleRate }) as unknown as AudioContextLike;
  } catch {
    try {
      return new Ctor() as unknown as AudioContextLike;
    } catch {
      return null;
    }
  }
}

export class LiveAudioPlayer {
  private readonly targetLeadSec: number;
  private readonly minLeadSec: number;
  private readonly maxLeadSec: number;
  private readonly createContext: (sampleRate: number) => AudioContextLike | null;

  private ctx: AudioContextLike | null = null;
  private gain: GainNodeLike | null = null;
  private active = new Set<ScheduledChunk>();
  private nextStartTime = 0;
  private unlocked = false;
  private muted = false;
  private hidden = false;
  private disposed = false;

  constructor(options: LiveAudioOptions = {}) {
    this.targetLeadSec = options.targetLeadSec ?? DEFAULT_TARGET_LEAD_SEC;
    this.minLeadSec = options.minLeadSec ?? DEFAULT_MIN_LEAD_SEC;
    this.maxLeadSec = options.maxLeadSec ?? DEFAULT_MAX_LEAD_SEC;
    this.createContext = options.createContext ?? defaultCreateContext;
  }

  get isUnlocked(): boolean {
    return this.unlocked;
  }

  get isMuted(): boolean {
    return this.muted;
  }

  /**
   * Unlocks WebAudio inside a real user gesture (pointer/mouse/key event).
   * Safe to call repeatedly; gracefully no-ops when `AudioContext` is unavailable.
   */
  unlock(sampleRate = 48000): boolean {
    if (this.disposed) return false;
    this.unlocked = true;
    const ctx = this.ensureContext(sampleRate);
    if (!ctx) return false;
    if (!this.hidden && !this.muted && ctx.state === "suspended") {
      void ctx.resume().catch(() => {});
    }
    return true;
  }

  setMuted(muted: boolean): void {
    if (this.disposed || this.muted === muted) return;
    this.muted = muted;
    if (this.gain) this.gain.gain.value = muted ? 0 : 1;
    if (muted) {
      this.stopAll();
      this.nextStartTime = 0;
    } else if (this.unlocked && !this.hidden && this.ctx?.state === "suspended") {
      void this.ctx.resume().catch(() => {});
    }
  }

  setHidden(hidden: boolean): void {
    if (this.disposed || this.hidden === hidden) return;
    this.hidden = hidden;
    if (hidden) {
      this.stopAll();
      this.nextStartTime = 0;
      if (this.ctx && this.ctx.state === "running") {
        void this.ctx.suspend().catch(() => {});
      }
    } else if (this.unlocked && !this.muted && this.ctx?.state === "suspended") {
      void this.ctx.resume().catch(() => {});
    }
  }

  /**
   * Decodes and schedules one PCM chunk. Returns `true` when scheduled, `false` when dropped/no-op.
   * Never creates or starts an `AudioContext` before `unlock()` is called on a real user gesture.
   */
  push(frame: AudioFrame): boolean {
    if (this.disposed || this.muted || this.hidden || !this.unlocked) return false;
    const { data, sampleRate, channels } = frame;
    if (!Number.isFinite(sampleRate) || sampleRate < MIN_SAMPLE_RATE || sampleRate > MAX_SAMPLE_RATE) return false;
    const pcm = decodePcmS16Le(data, channels);
    if (!pcm) return false;

    const ctx = this.ensureContext(sampleRate);
    if (!ctx || !this.gain || ctx.state !== "running") return false;

    const frameCount = pcm[0].length;
    const buffer = ctx.createBuffer(channels, frameCount, sampleRate);
    for (let ch = 0; ch < channels; ch++) buffer.copyToChannel(pcm[ch], ch);

    const now = ctx.currentTime;
    let startAt = this.nextStartTime;
    if (startAt < now + this.minLeadSec) {
      // Initial chunk or underrun: re-anchor cleanly at the target jitter buffer lead.
      startAt = now + this.targetLeadSec;
    } else if (startAt - now > this.maxLeadSec) {
      // Backlog drifted too far ahead: cancel not-yet-started future chunks and pull lead back in.
      let playingUntil = now + this.targetLeadSec;
      for (const item of [...this.active]) {
        if (item.startTime > now) {
          this.stopChunk(item);
        } else if (item.endTime > playingUntil) {
          playingUntil = item.endTime;
        }
      }
      startAt = Math.min(playingUntil, now + this.maxLeadSec);
    }

    const duration = buffer.duration > 0 ? buffer.duration : frameCount / sampleRate;
    const endTime = startAt + duration;
    const source = ctx.createBufferSource();
    source.buffer = buffer;
    source.connect(this.gain);

    const chunk: ScheduledChunk = { source, startTime: startAt, endTime };
    this.active.add(chunk);
    source.onended = () => {
      this.active.delete(chunk);
      try {
        source.disconnect?.();
      } catch {
        // Ignore already-disconnected nodes.
      }
    };
    try {
      source.start(startAt);
    } catch {
      this.active.delete(chunk);
      return false;
    }
    this.nextStartTime = endTime;
    return true;
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.stopAll();
    this.nextStartTime = 0;
    try {
      this.gain?.disconnect?.();
    } catch {
      // Ignore disconnect errors on shutdown.
    }
    this.gain = null;
    const ctx = this.ctx;
    this.ctx = null;
    if (ctx && ctx.state !== "closed") {
      void ctx.close().catch(() => {});
    }
  }

  private ensureContext(sampleRate: number): AudioContextLike | null {
    if (this.ctx) return this.ctx;
    const rate = Number.isFinite(sampleRate) && sampleRate >= MIN_SAMPLE_RATE && sampleRate <= MAX_SAMPLE_RATE ? sampleRate : 48000;
    const ctx = this.createContext(rate);
    if (!ctx) return null;
    const gain = ctx.createGain();
    gain.gain.value = this.muted ? 0 : 1;
    gain.connect(ctx.destination);
    this.ctx = ctx;
    this.gain = gain;
    return ctx;
  }

  private stopChunk(chunk: ScheduledChunk): void {
    this.active.delete(chunk);
    chunk.source.onended = null;
    try {
      chunk.source.stop();
    } catch {
      // Ignore sources that already ended.
    }
    try {
      chunk.source.disconnect?.();
    } catch {
      // Ignore disconnect errors.
    }
  }

  private stopAll(): void {
    for (const chunk of [...this.active]) this.stopChunk(chunk);
  }
}
