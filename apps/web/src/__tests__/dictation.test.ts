// @ts-ignore Bun provides this module when it runs the tests; the app itself doesn't install Bun's types.
import { expect, test } from "bun:test";

const {
  SPEECH_RATE,
  chooseAudioConstraints,
  createMeterAudioContext,
  downsampleToSpeechRate,
  encodeWav16k,
  extractActiveChannel,
} = await import("../composer/dictation");

test("createMeterAudioContext falls back cleanly when sinkId is rejected (WKWebView / Safari)", () => {
  const calls: unknown[] = [];
  class FakeWebKitAudioContext {
    get sinkId() {
      return "";
    }
    constructor(opts?: unknown) {
      calls.push(opts);
      if (opts && typeof opts === "object" && "sinkId" in opts) {
        throw new TypeError("sinkId is not supported");
      }
    }
  }
  const ctx = createMeterAudioContext(FakeWebKitAudioContext as unknown as typeof AudioContext);
  expect(ctx).toBeInstanceOf(FakeWebKitAudioContext);
  expect(calls).toEqual([{ sinkId: { type: "none" } }, undefined]);
});

test("createMeterAudioContext skips sinkId when prototype does not advertise it", () => {
  const calls: unknown[] = [];
  class PlainAudioContext {
    constructor(opts?: unknown) {
      calls.push(opts);
    }
  }
  const ctx = createMeterAudioContext(PlainAudioContext as unknown as typeof AudioContext);
  expect(ctx).toBeInstanceOf(PlainAudioContext);
  expect(calls).toEqual([undefined]);
});

test("extractActiveChannel isolates the live mic channel on multi-channel USB interfaces", () => {
  const n = 256;
  const silent = () => new Float32Array(n);
  const mic = new Float32Array(n);
  for (let i = 0; i < n; i++) mic[i] = Math.sin(i * 0.2) * 0.4;
  // Simulate a 10-channel interface (e.g. Vocaster) where only channel 3 has live speech.
  const channels = Array.from({ length: 10 }, (_, idx) => (idx === 3 ? mic : silent()));
  const out = extractActiveChannel(channels);
  expect(out).toBe(mic);
});

test("extractActiveChannel averages balanced stereo inputs", () => {
  const left = new Float32Array([0.4, -0.4, 0.2, -0.2]);
  const right = new Float32Array([0.2, -0.2, 0.4, -0.4]);
  const out = extractActiveChannel([left, right]);
  expect(out[0]).toBeCloseTo(0.3, 5);
  expect(out[1]).toBeCloseTo(-0.3, 5);
});

test("downsampleToSpeechRate converts 48 kHz audio to exact 16 kHz duration without trailing silence", () => {
  const samples48k = new Float32Array(48_000);
  for (let i = 0; i < samples48k.length; i++) samples48k[i] = Math.sin((2 * Math.PI * 440 * i) / 48_000) * 0.5;
  const down = downsampleToSpeechRate(samples48k, 48_000, SPEECH_RATE);
  expect(down.length).toBe(16_000);
  // Tail must still carry the tone (not padded silence).
  let tailPeak = 0;
  for (let i = 15_000; i < 16_000; i++) tailPeak = Math.max(tailPeak, Math.abs(down[i]!));
  expect(tailPeak).toBeGreaterThan(0.4);
});

test("encodeWav16k writes a valid 16 kHz mono PCM WAV header", async () => {
  const samples = new Float32Array([0, 0.5, -0.5, 1]);
  const blob = encodeWav16k(samples);
  expect(blob.type).toBe("audio/wav");
  const view = new DataView(await blob.arrayBuffer());
  expect(String.fromCharCode(view.getUint8(0), view.getUint8(1), view.getUint8(2), view.getUint8(3))).toBe("RIFF");
  expect(view.getUint32(24, true)).toBe(16_000);
  expect(view.getUint16(22, true)).toBe(1);
  expect(view.getUint32(40, true)).toBe(samples.length * 2);
});

test("chooseAudioConstraints uses ideal deviceId so unplugged mics fall back cleanly", () => {
  const withSaved = chooseAudioConstraints("usb-mic-1");
  expect(withSaved.deviceId).toEqual({ ideal: "usb-mic-1" });
  expect(withSaved.autoGainControl).toBe(true);
  const withoutSaved = chooseAudioConstraints(null);
  expect(withoutSaved.deviceId).toBeUndefined();
});
