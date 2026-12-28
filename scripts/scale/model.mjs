// A stand-in model for the load rig, in a process of its own so that its cost isn't counted as NB Code's.
//   node model.mjs <port> <seconds>
// Every reply streams at a natural pace, five words each 100 ms, for so many seconds. A message that contains
// [[read]] first asks for one file. GET /open tells how many replies stream now, and the most there ever were.
import { createServer } from "node:http";

const [port, seconds] = process.argv.slice(2).map(Number);
const PACE = 100;
const line = (delta, finish_reason = null) => `data: ${JSON.stringify({ choices: [{ index: 0, delta, finish_reason }] })}\n\n`;
const WORDS = Array.from({ length: 40 }, (_, i) => line({ content: `The header row ${i} moves ` }));
const END = `${line({}, "stop")}data: ${JSON.stringify({ choices: [], usage: { prompt_tokens: 900, completion_tokens: 50 * seconds } })}\n\ndata: [DONE]\n\n`;
const open = new Set();
const seen = { most: 0, started: 0, finished: 0, dropped: 0 };

// One clock for all replies: a timer for each would measure this server.
let tick = 0;
setInterval(() => {
  const words = WORDS[tick++ % WORDS.length], now = Date.now();
  for (const reply of open) {
    if (now < reply.until) reply.res.write(words);
    else {
      open.delete(reply);
      seen.finished++;
      reply.res.end(END);
    }
  }
}, PACE);

createServer(async (req, res) => {
  let raw = "";
  for await (const chunk of req) raw += chunk;
  res.setHeader("content-type", "application/json");
  if (req.url === "/open") return res.end(JSON.stringify({ open: open.size, ...seen }));
  if (req.method !== "POST") return res.end(JSON.stringify({ object: "list", data: [{ id: "mock-1", object: "model", context_length: 128_000 }] }));
  const { messages = [], stream } = JSON.parse(raw || "{}");
  if (!stream) return res.end(JSON.stringify({ choices: [{ index: 0, finish_reason: "stop", message: { role: "assistant", content: "Header" } }], usage: { prompt_tokens: 9, completion_tokens: 1 } }));
  res.writeHead(200, { "content-type": "text/event-stream" });
  if (messages.at(-1)?.role !== "tool" && JSON.stringify(messages.at(-1)).includes("[[read]]")) {
    res.write(line({ tool_calls: [{ index: 0, id: `call_${seen.started}`, type: "function", function: { name: "read_file", arguments: '{"path":"src/app.ts"}' } }] }));
    return res.end(`${line({}, "tool_calls")}data: [DONE]\n\n`);
  }
  res.flushHeaders();
  const reply = { res, until: Date.now() + seconds * 1000 };
  open.add(reply);
  seen.most = Math.max(seen.most, open.size);
  seen.started++;
  res.on("close", () => open.delete(reply) && seen.dropped++);
}).listen(port, "127.0.0.1", 4096, () => console.log("ready"));
