/** The page's side of `fromPage` in `public/sw.js`: it fetches a file from the connected computer and hands it over. */
const PASSED_ON = ["content-type", "content-length", "content-range", "accept-ranges", "cache-control"];

export interface FileQuestion {
  path: string;
  range: string | null;
  events: boolean;
}

/** How long to wait before each new try. A browser asks once for a picture, and shows it as broken from then on. */
const AGAIN_AFTER_MS = [300, 700, 1_500, 3_000, 5_000];

/** Asks again while the connection to the computer comes back. Reading a file twice changes nothing. */
async function askAgain(ask: typeof fetch, path: string, init: RequestInit & { signal: AbortSignal }, pauses: number[]): Promise<Response> {
  for (const pause of pauses) {
    try {
      return await ask(path, init);
    } catch (error) {
      if (init.signal.aborted) throw error;
      await new Promise((resolve) => setTimeout(resolve, pause));
      init.signal.throwIfAborted();
    }
  }
  return ask(path, init);
}

/** Answers one request piece by piece, each when the browser asks for it, so a video isn't held in memory. */
export async function answerFile({ path, range, events }: FileQuestion, port: MessagePort, ask: typeof fetch = window.fetch, pauses = AGAIN_AFTER_MS): Promise<void> {
  const stopped = new AbortController();
  let reader: ReadableStreamDefaultReader<Uint8Array> | undefined;
  const fail = () => {
    port.postMessage({ failed: true });
    port.close();
  };
  port.onmessage = async ({ data }: MessageEvent<"more" | "stop">) => {
    if (data === "stop") {
      stopped.abort();
      port.close();
      return;
    }
    try {
      const { done, value } = await reader!.read();
      port.postMessage({ done, piece: value });
      if (done) port.close();
    } catch {
      fail();
    }
  };
  try {
    const headers = new Headers(events ? { Accept: "text/event-stream" } : {});
    if (range) headers.set("Range", range);
    const answer = await askAgain(ask, path, { headers, signal: stopped.signal }, pauses);
    reader = answer.body?.getReader();
    port.postMessage({
      status: answer.status,
      headers: PASSED_ON.flatMap((name) => (answer.headers.has(name) ? [[name, answer.headers.get(name)]] : [])),
      empty: !reader,
    });
    if (!reader) port.close();
  } catch {
    fail();
  }
}
