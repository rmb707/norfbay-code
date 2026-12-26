/** Speech needs no more, and it keeps recordings small. */
const RATE = 16_000;

/** What the browser recorded, as the plain WAV that the router can measure the length of. */
export async function toWav(recording: Blob): Promise<Blob> {
  const decoded = await new OfflineAudioContext(1, 1, RATE).decodeAudioData(await recording.arrayBuffer());
  const mono = new OfflineAudioContext(1, Math.ceil(decoded.duration * RATE), RATE);
  const source = mono.createBufferSource();
  source.buffer = decoded;
  source.connect(mono.destination);
  source.start();
  return wavFile((await mono.startRendering()).getChannelData(0));
}

/** One channel of samples from -1 to 1, as 16-bit PCM behind the usual 44 bytes. */
export function wavFile(samples: Float32Array): Blob {
  const size = samples.length * 2;
  const view = new DataView(new ArrayBuffer(44 + size));
  const text = (at: number, letters: string) => [...letters].forEach((letter, i) => view.setUint8(at + i, letter.charCodeAt(0)));
  text(0, "RIFF");
  view.setUint32(4, 36 + size, true);
  text(8, "WAVEfmt ");
  view.setUint32(16, 16, true); // Bytes of format that follow
  view.setUint16(20, 1, true); // PCM
  view.setUint16(22, 1, true); // Channels
  view.setUint32(24, RATE, true);
  view.setUint32(28, RATE * 2, true); // Bytes a second
  view.setUint16(32, 2, true); // Bytes a sample
  view.setUint16(34, 16, true); // Bits a sample
  text(36, "data");
  view.setUint32(40, size, true);
  samples.forEach((sample, i) => view.setInt16(44 + i * 2, Math.max(-1, Math.min(1, sample)) * 32_767, true));
  return new Blob([view.buffer], { type: "audio/wav" });
}
