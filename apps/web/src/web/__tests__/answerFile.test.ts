// @ts-ignore Bun provides this module when running tests.
import { expect, test } from "bun:test";
import { answerFile, type FileQuestion } from "../answerFile";

/** Asks like `public/sw.js` does. */
function browser(question: FileQuestion, ask: typeof fetch) {
  const { port1, port2 } = new MessageChannel();
  const next = () => new Promise<Record<string, unknown>>((resolve) => (port1.onmessage = ({ data }) => resolve(data)));
  const head = next();
  void answerFile(question, port2, ask, [0, 0]);
  return { head, stop: () => port1.postMessage("stop"), more: () => { const answer = next(); port1.postMessage("more"); return answer; }, close: () => port1.close() };
}
const picture = { path: "/api/fs/raw?path=a.png", range: null, events: false };

test("passes a file on piece by piece, with only the headers a picture needs", async () => {
  const asked: { url: string; range: string | null }[] = [];
  let given = 0;
  const { head, more, close } = browser({ ...picture, range: "bytes=2-" }, (async (url: string, init: RequestInit) => {
    asked.push({ url, range: new Headers(init.headers).get("range") });
    const body = new ReadableStream({ pull: (stream) => (given === 3 ? stream.close() : stream.enqueue(new Uint8Array([++given]))) }, { highWaterMark: 0 });
    return new Response(body, { status: 206, headers: { "Content-Type": "image/png", "Content-Range": "bytes 2-4/5", "X-Secret": "1", "Content-Security-Policy": "sandbox" } });
  }) as unknown as typeof fetch);
  expect(await head).toEqual({ status: 206, headers: [["content-type", "image/png"], ["content-range", "bytes 2-4/5"]], empty: false });
  expect(asked).toEqual([{ url: picture.path, range: "bytes=2-" }]);
  expect(given).toBe(0);
  for (const piece of [1, 2, 3]) expect(await more()).toEqual({ done: false, piece: new Uint8Array([piece]) });
  expect(await more()).toEqual({ done: true, piece: undefined });
  close();
});

test("asks again while the connection comes back, for a browser asks only once", async () => {
  let asked = 0;
  const { head, close } = browser(picture, (async () => {
    if (++asked < 3) throw new TypeError("Failed to fetch");
    return new Response("x", { headers: { "Content-Type": "image/png" } });
  }) as unknown as typeof fetch);
  expect((await head).status).toBe(200);
  expect(asked).toBe(3);
  close();
});

test("says so when the computer can't be reached, and stops when the browser does", async () => {
  const lost = browser(picture, (async () => { throw new TypeError("Failed to fetch"); }) as unknown as typeof fetch);
  expect(await lost.head).toEqual({ failed: true });
  lost.close();

  let stopped = false;
  const { head, stop, close } = browser(picture, (async (_: string, { signal }: RequestInit) => {
    signal!.addEventListener("abort", () => (stopped = true));
    return new Response(new ReadableStream({ pull: () => new Promise(() => {}) }));
  }) as unknown as typeof fetch);
  await head;
  stop();
  for (let i = 0; i < 100 && !stopped; i++) await new Promise((resolve) => setTimeout(resolve, 5));
  expect(stopped).toBe(true);
  close();
});
