// A scripted OpenAI-compatible model, so turns run end to end without a real provider.
// The last user message picks the behaviour:
//   [[error 429]]  the request fails with that status     [[slow]]  streams one word every 150 ms
//   [[think]]      streams reasoning first                [[long]]  about 400 lines of Markdown
//   [[tool NAME {"json":"args"}]]  calls that tool, then replies with what it returned, or with TEXT after [[then TEXT]]
//   [[say TEXT]]  replies with exactly that                [[wait 9]]  says nothing for 9 seconds, like a busy machine
//   [[draft 9]]    takes 9 seconds to write the arguments of its tool call
//   [[steps 9]]    reads part-1.txt to part-9.txt, one after the other, 0.7 seconds each
// A check of a goal is answered with "not met" until the agent has written "All tests pass".
// The news that a thread is done is answered with "[quiet]", which its person doesn't see.
// Asked for the message a person sends next, it says "Run the tests".
// Anything else is answered with a short Markdown reply.
// An address with /locked/ in it wants the key "open-sesame".
import { createServer } from "node:http";

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const REPLY = "Here is the plan.\n\n1. Read `src/app.ts`.\n2. Change the **header**.\n\n```ts\nconst gap = 8;\n```\n\nDone.";
const textOf = (message) =>
  typeof message?.content === "string" ? message.content : (message?.content ?? []).map((part) => part.text ?? "").join("\n");

export function startMockModel(port) {
  const requests = [];
  // Multi-agent checks can script the next model response without putting test directives in the user's task.
  const script = { reply: null };
  const models = ["mock-1", "quick-1"];
  /** What else this server hands out, by path: a check puts the list of coding agents and their downloads here. */
  const files = new Map();
  const server = createServer(async (req, res) => {
    let raw = "";
    for await (const chunk of req) raw += chunk;
    if (req.url.includes("/locked/") && req.headers.authorization !== "Bearer open-sesame") {
      res.writeHead(401, { "content-type": "application/json" });
      res.end(JSON.stringify({ error: { message: "mock: wrong key" } }));
      return;
    }
    if (req.url.endsWith("/models")) {
      res.setHeader("content-type", "application/json");
      res.end(JSON.stringify({ object: "list", data: models.map((model) => (typeof model === "string" ? { id: model, object: "model", context_length: 32_000 } : model)) }));
      return;
    }
    if (req.method !== "POST") {
      const file = files.get(req.url);
      res.writeHead(file === undefined ? 404 : 200).end(file);
      return;
    }
    const body = JSON.parse(raw || "{}");
    requests.push(body);
    const messages = body.messages ?? [];
    const prompt = textOf(messages.findLast((message) => message.role === "user"));
    const asked = script.reply?.(prompt, messages) ?? prompt;
    const answering = messages.at(-1)?.role === "tool" ? textOf(messages.at(-1)) : null;
    const failure = asked.match(/\[\[error (\d+)\]\]/);
    if (failure) {
      res.writeHead(Number(failure[1]), { "content-type": "application/json" });
      res.end(JSON.stringify({ error: { message: `mock failure ${failure[1]}` } }));
      return;
    }
    const evidence = asked.match(/<evidence>([\s\S]*)<\/evidence>/)?.[1];
    const taken = messages.slice(messages.findLastIndex((message) => message.role === "user")).filter((message) => message.role === "tool").length;
    const step = taken < Number(asked.match(/\[\[steps (\d+)\]\]/)?.[1] ?? 0);
    const tool = step ? ["", "read_file", `{"path":"part-${taken + 1}.txt"}`]
      : answering === null && evidence === undefined ? asked.match(/\[\[tool (\w+) (\{[\s\S]*?\})\]\]/) : null;
    const reply = evidence !== undefined
      ? JSON.stringify(/All tests pass/.test(evidence) ? { result: "met", reason: "All 40 tests pass" } : { result: "not_met", reason: "2 tests still fail in the parser" })
      : /likely send next/.test(textOf(messages[0])) ? "Run the tests"
      : answering !== null ? (asked.match(/\[\[then ([\s\S]+?)\]\]/)?.[1] ?? `The tool returned:\n\n${answering.slice(0, 400)}`)
      : /\[\[long\]\]/.test(asked) ? Array.from({ length: 400 }, (_, i) => (i % 9 ? `- item ${i} with some words` : `\n## Part ${i}\n`)).join("\n")
      // A follow-up to an edit comes with the first instruction, and is what counts.
      : (asked.slice(asked.lastIndexOf("<follow_up>") + 1).match(/\[\[say ([\s\S]+?)\]\]/)?.[1] ?? (/^(\[SENT TO YOU WHILE YOU WORK[^\]]*\]\s*)?\[From .*I'm done\./s.test(asked) ? "[quiet]" : REPLY));
    const usage = { prompt_tokens: Math.ceil(JSON.stringify(messages).length / 4), completion_tokens: Math.ceil(reply.length / 4) };
    if (!body.stream) {
      res.setHeader("content-type", "application/json");
      res.end(JSON.stringify({ choices: [{ index: 0, finish_reason: "stop", message: { role: "assistant", content: reply } }], usage }));
      return;
    }
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.flushHeaders();
    await sleep(1000 * Number(asked.match(/\[\[wait (\d+)\]\]/)?.[1] ?? 0));
    if (step) await sleep(700);
    const send = (delta, finish_reason = null) => res.write(`data: ${JSON.stringify({ choices: [{ index: 0, delta, finish_reason }] })}\n\n`);
    const pause = /\[\[slow\]\]/.test(asked) ? 150 : 4;
    if (/\[\[think\]\]/.test(asked)) {
      for (const word of "Checking the header first, then the message rows. ".split(/(?<= )/)) { send({ reasoning_content: word }); await sleep(pause); }
    }
    if (tool) {
      send({ tool_calls: [{ index: 0, id: `call_${requests.length}`, type: "function", function: { name: tool[1], arguments: "" } }] });
      await sleep(1000 * Number(asked.match(/\[\[draft (\d+)\]\]/)?.[1] ?? 0));
      send({ tool_calls: [{ index: 0, function: { arguments: tool[2] } }] });
      send({}, "tool_calls");
    } else {
      for (const word of reply.split(/(?<=\s)/)) {
        if (res.destroyed) return;
        send({ content: word });
        await sleep(pause);
      }
      send({}, asked.match(/\[\[finish (\w+)\]\]/)?.[1] ?? "stop");
    }
    res.write(`data: ${JSON.stringify({ choices: [], usage })}\n\n`);
    res.end("data: [DONE]\n\n");
  });
  return new Promise((resolve) => server.listen(port, "127.0.0.1", () => resolve({ requests, models, files, script, close: () => server.close() })));
}
