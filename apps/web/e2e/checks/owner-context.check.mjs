// The user can interrupt a reply. A later session needs the original even if it was too long for a preview.
import { connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 1, threads: 2, messages: 0 };

export default async function ({ sandbox, check }) {
  const [{ threads }] = sandbox.projects;
  const thread_id = threads[0].id;
  const root = "/api/threads/" + thread_id;
  const mcp = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home });
  const read = (args) => mcp.call("nb_thread_read", { thread_id, ...args });
  try {
    await mcp.request("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "check", version: "1" } });
    const text = "Keep the original start. " + "One 🌍. ".repeat(680) + "The ferry is optional. " + "More detail. ".repeat(400) + "Do not change the ending.";
    await sandbox.api("POST", root + "/send", { content: text });
    const state = () => sandbox.api("GET", root + "/state");
    check("the original reply ends", await poll(async () => (await state()).timeline.some(m => m.role === "assistant"), 15000));
    const preview = (await read({ limit: 10 })).data.messages;
    const original = preview.find(m => m.role === "user");
    const reply = preview.find(m => m.role === "assistant");
    check("the normal preview stays short", original.content.length < text.length && original.content.includes("truncated"));
    const search = (await read({ request_query: "FERRY IS OPTIONAL", limit: 1 })).data;
    check("search finds a detail outside the preview", search.messages.length === 1 && search.messages[0].id === original.id);
    const after = (await read({ request_query: "ferry", before: search.next_before })).data;
    check("request search continues without repeating the match", after.messages.length === 0 && after.next_before === null);
    const older = await read({ before: reply.id, limit: 1 });
    check("the earlier page points at the original", older.data.messages[0]?.id === original.id);
    let rebuilt = "", offset = 0;
    for (let page = 0; page < 5 && offset !== null; page++) {
      const part = (await read({ message_id: original.id, offset })).data;
      check("page covers the requested characters", part.offset === offset && part.characters === Array.from(text).length && Array.from(part.content).length <= 4000);
      rebuilt += part.content;
      offset = part.next_offset;
    }
    check("all pages restore the middle and both ends exactly", offset === null && text === rebuilt);
    check("a message from another thread is rejected", (await read({ thread_id: threads[1].id, message_id: original.id })).failed);
    check("an assistant reply is not an owner request", (await read({ message_id: reply.id })).failed);
    check("out of range offsets fail", (await read({ message_id: original.id, offset: text.length + 1 })).failed);
    await sandbox.api("POST", root + "/send", { content: "A note from an agent", by_agent: true });
    const note = (await state()).timeline.find(m => m.content === "A note from an agent");
    check("search excludes agent notes", (await read({ request_query: "note from an agent" })).data.messages.length === 0);
    check("agent notes cannot be recovered as user direction", !!note && (await read({ message_id: note.id })).failed);
  } finally {
    mcp.close();
  }
}
