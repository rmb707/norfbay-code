// An agent that comes across a private key in the project gets no part of it, and none is kept: not in the chat, not on disk.
import { generateKeyPairSync } from "node:crypto";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const options = { projects: 1, threads: 3, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { dir, project, threads } = sandbox.projects[0];
  // Made for this check. Longer than the 40 matches a search shows of one file.
  const key = generateKeyPairSync("rsa", { modulusLength: 4096 }).privateKey.export({ type: "pkcs1", format: "pem" });
  writeFileSync(join(dir, "server.txt"), key);
  const rows = key.split("\n").filter((line) => line && !line.startsWith("-----"));
  const partsIn = (text) => rows.filter((row) => text.includes(row.slice(0, 32))).length;
  // `/` and `+` mean something in a pattern.
  const middle = rows.slice(20).map((row) => row.match(/[A-Za-z0-9]{8,16}/)?.[0]).find(Boolean);

  const page = await chrome.page(sandbox.base);
  const steps = [
    ["a search that finds every line", "search_files", { pattern: ".", glob: "server.txt" }],
    ["a search that finds a line in the middle", "search_files", { pattern: middle, glob: "server.txt" }],
    ["a part of the file", "read_file", { path: "server.txt", start_line: 12, end_line: 30 }],
  ];
  for (const [at, [what, tool, args]] of steps.entries()) {
    const thread = threads[at];
    const before = sandbox.model.requests.length;
    await page.goto(`/?project=${project.id}&thread=${thread.id}`);
    await page.until("document.querySelector('textarea')");
    await sandbox.api("POST", `/api/threads/${thread.id}/send`, { content: `[[tool ${tool} ${JSON.stringify(args)}]]` });
    check(`${what}: the turn ends`, await page.until("document.body.innerText.includes('The tool returned')"));
    const sent = sandbox.model.requests.slice(before).flatMap((request) => request.messages ?? []).filter((message) => message.role === "tool").map((message) => JSON.stringify(message.content)).join("\n");
    check(`${what}: the model learns that a key is there, and gets none of it`, sent.includes("[PRIVATE_KEY]") && partsIn(sent) === 0, `${partsIn(sent)} of ${rows.length} lines sent`);
    const state = JSON.stringify(await sandbox.api("GET", `/api/threads/${thread.id}/state`));
    check(`${what}: nor does the chat`, partsIn(state) === 0, `${partsIn(state)} lines in the chat`);
  }
  // The project itself is outside of the home folder.
  const kept = readdirSync(sandbox.home, { recursive: true, withFileTypes: true }).filter((entry) => entry.isFile()).map((entry) => join(entry.parentPath, entry.name));
  const found = kept.map((file) => [file.slice(sandbox.home.length + 1), partsIn(readFileSync(file, "latin1"))]).filter(([, count]) => count);
  check("nothing of it is on disk", kept.length > 0 && found.length === 0, found.map(([file, count]) => `${file}: ${count} lines`).join(", "));
}
