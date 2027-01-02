// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";
import {
  LiveAudioPlayer,
  decodePcmS16Le,
  type AudioBufferLike,
  type AudioBufferSourceNodeLike,
  type AudioContextLike,
  type GainNodeLike,
} from "../browser/liveAudio";

function encodeS16Le(samples: number[]): string {
  const buf = new ArrayBuffer(samples.length * 2);
  const view = new DataView(buf);
  for (let i = 0; i < samples.length; i++) view.setInt16(i * 2, samples[i], true);
  let bin = "";
  const bytes = new Uint8Array(buf);
  for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
  return btoa(bin);
}

interface RecordedSource extends AudioBufferSourceNodeLike {
  startedAt: number | null;
  stopped: boolean;
  disconnected: boolean;
  channels: Float32Array[];
}

class FakeAudioContext implements AudioContextLike {
  currentTime = 1.0;
  state: "suspended" | "running" | "closed" = "suspended";
  readonly destination = { kind: "destination" };
  readonly sources: RecordedSource[] = [];
  readonly gainNode: GainNodeLike & { disconnected: boolean };
  resumeCalls = 0;
  suspendCalls = 0;
  closeCalls = 0;

  constructor(readonly sampleRate: number) {
    this.gainNode = {
      gain: { value: 1 },
      disconnected: false,
      connect() {},
      disconnect() {
        this.disconnected = true;
      },
    };
  }

  createBuffer(numberOfChannels: number, length: number, sampleRate: number): AudioBufferLike {
    const channels = Array.from({ length: numberOfChannels }, () => new Float32Array(length));
    return {
      duration: length / sampleRate,
      copyToChannel(source: Float32Array, channelNumber: number) {
        channels[channelNumber].set(source);
      },
      // Expose channels internally for assertions via cast.
      _channels: channels,
    } as AudioBufferLike & { _channels: Float32Array[] };
  }

  createBufferSource(): AudioBufferSourceNodeLike {
    const source: RecordedSource = {
      buffer: null,
      onended: null,
      startedAt: null,
      stopped: false,
      disconnected: false,
      channels: [],
      connect() {},
      disconnect() {
        this.disconnected = true;
      },
      start(when = 0) {
        this.startedAt = when;
        const buf = this.buffer as (AudioBufferLike & { _channels?: Float32Array[] }) | null;
        if (buf?._channels) this.channels = buf._channels;
      },
      stop() {
        this.stopped = true;
      },
    };
    this.sources.push(source);
    return source;
  }

  createGain(): GainNodeLike {
    return this.gainNode;
  }

  async resume(): Promise<void> {
    this.resumeCalls++;
    if (this.state === "suspended") this.state = "running";
  }

  async suspend(): Promise<void> {
    this.suspendCalls++;
    if (this.state === "running") this.state = "suspended";
  }

  async close(): Promise<void> {
    this.closeCalls++;
    this.state = "closed";
  }
}

test("decodePcmS16Le decodes interleaved stereo s16le to normalized Float32 channels", () => {
  // 3 stereo frames: (-32768, 32767), (0, -16384), (16384, -1)
  const b64 = encodeS16Le([-32768, 32767, 0, -16384, 16384, -1]);
  const channels = decodePcmS16Le(b64, 2);
  expect(channels).not.toBeNull();
  expect(channels!.length).toBe(2);
  expect(channels![0].length).toBe(3);
  expect(channels![1].length).toBe(3);

  expect(channels![0][0]).toBe(-1);
  expect(channels![1][0]).toBeCloseTo(32767 / 32768, 6);
  expect(channels![0][1]).toBe(0);
  expect(channels![1][1]).toBe(-0.5);
  expect(channels![0][2]).toBe(0.5);
  expect(channels![1][2]).toBeCloseTo(-1 / 32768, 6);
});

test("decodePcmS16Le rejects empty, invalid base64, short payloads, and bad channel counts", () => {
  expect(decodePcmS16Le("", 2)).toBeNull();
  expect(decodePcmS16Le("!!!not-valid-base64!!!", 2)).toBeNull();
  // Only 2 bytes (1 mono sample) is insufficient for 1 stereo frame (4 bytes).
  expect(decodePcmS16Le(encodeS16Le([1000]), 2)).toBeNull();
  expect(decodePcmS16Le(encodeS16Le([1000, 2000]), 0)).toBeNull();
  expect(decodePcmS16Le(encodeS16Le([1000, 2000]), 9)).toBeNull();
  expect(decodePcmS16Le(encodeS16Le([1000, 2000]), 1.5)).toBeNull();
});

test("LiveAudioPlayer no-ops cleanly before user gesture and when AudioContext is unavailable", () => {
  const pcm = encodeS16Le(new Array(960).fill(1000));
  let created = 0;
  const player = new LiveAudioPlayer({
    createContext: (sr) => {
      created++;
      return new FakeAudioContext(sr);
    },
  });

  // Never allocates or plays before unlock() on real user gesture.
  expect(player.push({ data: pcm, sampleRate: 48000, channels: 2 })).toBe(false);
  expect(created).toBe(0);

  // Gracefully no-ops when AudioContext is unavailable (headless/non-browser runtimes).
  const headless = new LiveAudioPlayer({ createContext: () => null });
  expect(headless.unlock()).toBe(false);
  expect(headless.push({ data: pcm, sampleRate: 48000, channels: 2 })).toBe(false);
  headless.dispose();
});

test("LiveAudioPlayer schedules contiguous chunks and clamps runaway drift", () => {
  // 480 stereo frames @ 48000 Hz = 0.01s (10ms) per chunk.
  const tenMs = encodeS16Le(new Array(480 * 2).fill(4096));
  // 4800 stereo frames @ 48000 Hz = 0.10s (100ms) per chunk.
  const hundredMs = encodeS16Le(new Array(4800 * 2).fill(8192));

  let ctx!: FakeAudioContext;
  const player = new LiveAudioPlayer({
    targetLeadSec: 0.06,
    minLeadSec: 0.005,
    maxLeadSec: 0.25,
    createContext: (sr) => {
      ctx = new FakeAudioContext(sr);
      return ctx;
    },
  });

  expect(player.unlock(48000)).toBe(true);
  expect(ctx.state).toBe("running");

  // Chunk 1 anchors at currentTime (1.0) + targetLeadSec (0.06) = 1.06, ends at 1.07.
  expect(player.push({ data: tenMs, sampleRate: 48000, channels: 2 })).toBe(true);
  expect(ctx.sources[0].startedAt).toBeCloseTo(1.06, 6);

  // Chunk 2 schedules contiguously right after chunk 1 at 1.07 (no gap, no overlap).
  expect(player.push({ data: tenMs, sampleRate: 48000, channels: 2 })).toBe(true);
  expect(ctx.sources[1].startedAt).toBeCloseTo(1.07, 6);

  // Push burst of 100ms chunks so queue exceeds maxLeadSec (0.25s ahead of 1.0).
  // Chunk 3: 1.08 -> 1.18 (lead 0.08)
  expect(player.push({ data: hundredMs, sampleRate: 48000, channels: 2 })).toBe(true);
  expect(ctx.sources[2].startedAt).toBeCloseTo(1.08, 6);
  // Chunk 4: 1.18 -> 1.28 (lead 0.18 <= 0.25)
  expect(player.push({ data: hundredMs, sampleRate: 48000, channels: 2 })).toBe(true);
  expect(ctx.sources[3].startedAt).toBeCloseTo(1.18, 6);
  // Chunk 5 arrives when nextStartTime is 1.28 (lead 0.28 > 0.25): future queued sources are cancelled and lead clamps back to 1.06.
  expect(player.push({ data: hundredMs, sampleRate: 48000, channels: 2 })).toBe(true);
  expect(ctx.sources[0].stopped).toBe(true);
  expect(ctx.sources[3].stopped).toBe(true);
  expect(ctx.sources[4].startedAt).toBeCloseTo(1.06, 6);

  // Underrun recovery: advance currentTime past queued end (1.16) to 2.0 -> re-anchors at 2.06.
  ctx.currentTime = 2.0;
  expect(player.push({ data: tenMs, sampleRate: 48000, channels: 2 })).toBe(true);
  expect(ctx.sources[5].startedAt).toBeCloseTo(2.06, 6);

  // Negative cases: invalid sampleRate or malformed base64 are ignored without throwing.
  expect(player.push({ data: tenMs, sampleRate: 0, channels: 2 })).toBe(false);
  expect(player.push({ data: tenMs, sampleRate: Number.NaN, channels: 2 })).toBe(false);
  expect(player.push({ data: "bad!base64", sampleRate: 48000, channels: 2 })).toBe(false);

  player.dispose();
});

test("LiveAudioPlayer handles mute, hidden tab suspend/resume, and dispose cleanup", () => {
  const chunk = encodeS16Le(new Array(480 * 2).fill(2048));
  let ctx!: FakeAudioContext;
  const player = new LiveAudioPlayer({
    createContext: (sr) => {
      ctx = new FakeAudioContext(sr);
      return ctx;
    },
  });

  player.unlock();
  expect(player.push({ data: chunk, sampleRate: 48000, channels: 2 })).toBe(true);
  expect(ctx.sources[0].stopped).toBe(false);

  // Muting zeroes gain, stops active sources immediately, and rejects further chunks.
  player.setMuted(true);
  expect(ctx.gainNode.gain.value).toBe(0);
  expect(ctx.sources[0].stopped).toBe(true);
  expect(player.push({ data: chunk, sampleRate: 48000, channels: 2 })).toBe(false);

  // Unmuting restores gain and allows scheduling again.
  player.setMuted(false);
  expect(ctx.gainNode.gain.value).toBe(1);
  expect(player.push({ data: chunk, sampleRate: 48000, channels: 2 })).toBe(true);
  expect(ctx.sources[1].stopped).toBe(false);

  // Hiding tab stops active sources and suspends AudioContext; returning resumes it.
  player.setHidden(true);
  expect(ctx.sources[1].stopped).toBe(true);
  expect(ctx.suspendCalls).toBe(1);
  expect(ctx.state).toBe("suspended");
  expect(player.push({ data: chunk, sampleRate: 48000, channels: 2 })).toBe(false);

  player.setHidden(false);
  expect(ctx.state).toBe("running");
  expect(player.push({ data: chunk, sampleRate: 48000, channels: 2 })).toBe(true);

  // Disposing stops remaining sources, disconnects gain, closes AudioContext, and ignores later calls.
  player.dispose();
  expect(ctx.sources[2].stopped).toBe(true);
  expect(ctx.gainNode.disconnected).toBe(true);
  expect(ctx.closeCalls).toBe(1);
  expect(ctx.state).toBe("closed");
  expect(player.push({ data: chunk, sampleRate: 48000, channels: 2 })).toBe(false);
  expect(player.unlock()).toBe(false);
});
