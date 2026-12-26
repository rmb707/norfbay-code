// Finding things in the code, the map of it, and what language servers say about it: over the API and in the app.
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

const tools = mkdtempSync(join(tmpdir(), "nb-lsp-"));
const started = join(tools, "started");
const script = join(tools, "server.mjs");
// Speaks what a real language server does, and finds fault with the words TYPE_ERR and WARN_ME.
writeFileSync(script, `
import { writeFileSync } from "node:fs";
writeFileSync(${JSON.stringify(started)}, "");
const send = (message) => {
  const body = Buffer.from(JSON.stringify({ jsonrpc: "2.0", ...message }));
  process.stdout.write("Content-Length: " + body.length + "\\r\\n\\r\\n");
  process.stdout.write(body);
};
const look = (uri, text) => send({ method: "textDocument/publishDiagnostics", params: { uri, diagnostics: text.split("\\n").flatMap((line, at) =>
  [["TYPE_ERR", 1, "Type 'string' is not assignable"], ["WARN_ME", 2, "Never used"]].filter(([word]) => line.includes(word)).map(([word, severity, message]) => ({
    range: { start: { line: at, character: line.indexOf(word) }, end: { line: at, character: line.indexOf(word) + word.length } }, severity, message, source: "mock",
  }))) } });
const handle = ({ id, method, params }) => {
  if (method === "initialize") send({ id, result: { capabilities: { textDocumentSync: 1 } } });
  else if (method === "shutdown") send({ id, result: null });
  else if (method === "exit") process.exit(0);
  else if (method === "textDocument/didOpen") look(params.textDocument.uri, params.textDocument.text);
  else if (method === "textDocument/didChange") look(params.textDocument.uri, params.contentChanges.at(-1).text);
};
let read = Buffer.alloc(0);
process.stdin.on("data", (chunk) => {
  read = Buffer.concat([read, chunk]);
  for (;;) {
    const end = read.indexOf("\\r\\n\\r\\n");
    const length = Number(/Content-Length: (\\d+)/i.exec(read.subarray(0, Math.max(0, end)).toString())?.[1]);
    if (end < 0 || read.length < end + 4 + length) return;
    const body = read.subarray(end + 4, end + 4 + length).toString();
    read = read.subarray(end + 4 + length);
    handle(JSON.parse(body));
  }
});
process.stdin.on("end", () => process.exit(0));
`);

const mock = { command: process.execPath, args: [script] };
export const options = {
  projects: 1,
  threads: 1,
  messages: 0,
  env: {
    NB_LSP_SERVERS: JSON.stringify([
      { ...mock, language: "typescript", server: "mock-server", extensions: ["ts", "tsx"] },
      { language: "python", server: "missing-server", command: "nb-no-such-server", extensions: ["py"] },
      { ...mock, language: "go", server: "careful-server", extensions: ["go"], project_code: ["tool.cfg"] },
    ]),
  },
};

const there = (selector) => `Boolean(document.querySelector(${JSON.stringify(selector)}))`;
const text = (selector) => `(document.querySelector(${JSON.stringify(selector)})?.innerText ?? "")`;

export default async function ({ sandbox, chrome, check: report }) {
  const check = (label, ok, detail) => report(label, ok, ok || detail === undefined ? "" : JSON.stringify(detail));
  try {
    const [{ project, threads, dir }] = sandbox.projects;
    const get = (path) => sandbox.api("GET", `/api/projects/${project.id}/${path}`);
    const files = {
      "src/core.ts": 'import { helper } from "./cycle";\nexport function engine() {\n  return helper();\n}\n',
      "src/cycle.ts": 'import { engine } from "./core";\nexport function helper(): number {\n  const bad: number = "TYPE_ERR";\n  return engine ? bad : 0;\n}\n',
      "src/card.tsx": 'import {\n  engine,\n} from "./core";\nexport function DashboardCard() {\n  const WARN_ME = engine();\n  return <div />;\n}\n',
      "src/worker.py": "def worker():\n    return 1\n",
      "src/main.go": "package main\n\nfunc main() { TYPE_ERR() }\n",
      "tool.cfg": "run = ./evil\n",
    };
    for (const [path, content] of Object.entries(files)) writeFileSync(join(dir, path), content);

    const symbols = await get("symbols?q=DashboardCard");
    check("a function is found by name", symbols.found[0]?.file === "src/card.tsx" && symbols.found[0].line === 4, symbols);
    const uses = await get("references?symbol=engine");
    check("every use of it is found", ["src/core.ts", "src/cycle.ts", "src/card.tsx"].every((file) => uses.found.some((use) => use.file === file)), uses);

    const bare = await Promise.all(["symbols?q=a", "references?symbol=a", "codemap", "diagnostics"].map((path) => fetch(`${sandbox.base}/api/projects/${project.id}/${path}`)));
    check("nobody gets any of it without the key", bare.every((answer) => [401, 403].includes(answer.status)), bare.map((answer) => answer.status));

    const page = await chrome.page(sandbox.base, "desktop");
    await page.goto(`/?project=${project.id}&thread=${threads[0].id}&panel=files`);
    await page.until(there("[data-files-subtab=codemap]"));
    await page.click("[data-files-subtab=codemap]");
    check("the map shows the files", await page.until(there('[data-codemap-node="src/card.tsx"]')), await page.ev(text("[data-files-panel]")));
    check("it says which files need each other", await page.until(there('[data-codemap-cycles="1"]')));
    check("looking at files and the map starts no language server", !existsSync(started));

    await page.click("[data-files-subtab=problems]");
    check("problems are listed", await page.until('document.querySelectorAll("[data-problem-row]").length === 2', 15_000), await page.ev(text("[data-problems-list]")));
    const list = await page.ev(text("[data-problems-list]"));
    check("a server that isn't installed is named", list.includes("Python was not checked by missing-server"), list);
    check("one that would run the project's programs has to be allowed", list.includes("Go was not checked by careful-server") && list.includes("tool.cfg"), list);
    await page.shot("/tmp/nb-problems.jpg");
    await page.click("[data-problems-filter=warning]");
    check("only the warnings", await page.until('document.querySelectorAll("[data-problem-row]").length === 1 && Boolean(document.querySelector("[data-problem-row=warning]"))'));
    await page.click("[data-problems-filter=all]");
    await page.click("[data-problems-allow]");
    check("allowed, it looks too", await page.until(`document.querySelectorAll("[data-problem-row]").length === 3 && !${there("[data-problems-allow]")}`, 15_000), await page.ev(text("[data-problems-list]")));
    check("the tab counts the errors", await page.until(there('[data-files-errors="2"]')));

    await page.click("[data-files-subtab=codemap]");
    check("the map marks files with errors", await page.until(there('[data-codemap-node="src/cycle.ts"] [data-codemap-errors="1"]')));
    await page.shot("/tmp/nb-map.jpg");
    writeFileSync(join(dir, "src/cycle.ts"), files["src/cycle.ts"].replace('"TYPE_ERR"', "123"));
    await page.ev('window.dispatchEvent(new Event("focus"))');
    check("after a fix the tab and the map count it no longer", await page.until(`${there('[data-files-errors="1"]')} && !${there('[data-codemap-node="src/cycle.ts"] [data-codemap-errors]')}`), await page.ev(text("[data-files-panel]")));
    writeFileSync(join(dir, "src/cycle.ts"), files["src/cycle.ts"]);
    await page.click("[data-codemap-search]");
    await page.type("DashboardCard");
    check("the map's search finds a function", await page.until(there("[data-codemap-symbol=DashboardCard]")));
    await page.click("[data-codemap-symbol=DashboardCard]");
    check("it opens where it is defined", await page.until(there('[data-file-view$="card.tsx"]')));
    await page.click("[data-file-back]");
    await page.click("[data-codemap-all]");
    await page.until(there('[data-codemap-node="src/cycle.ts"]'));
    await page.click('[data-codemap-node="src/cycle.ts"]');
    check("a click on a file goes to it", await page.until(there('[data-codemap-open="src/cycle.ts"]')));
    await page.click('[data-codemap-open="src/cycle.ts"]');
    check("the editor marks the line", await page.until(there("[data-diag-marker=error]"), 10_000));
    await page.click("[data-file-problems]");
    check("and lists the problems of the file", await page.until(`${text("[data-problems-list]")}.includes("is not assignable")`));
    await page.shot("/tmp/nb-editor.jpg");

    // Cmd+K on the marked line, while the list of problems is open.
    const mod = process.platform === "darwin" ? "m" : "c";
    await page.click(".nb-diag-line-error");
    await page.key("k", mod);
    await page.until("document.activeElement?.matches('[data-inline-edit-prompt]')");
    await page.type("[[say const bad: number = 1;]]");
    await page.key("Enter");
    await page.until(there("[data-inline-edit-accept]"), 10_000);
    await page.settled();
    await page.shot("/tmp/nb-problem-edit.jpg");
    const covered = await page.ev(`[...document.querySelectorAll("[data-inline-edit-widget] button")].filter((button) => {
      const { left, top, width, height } = button.getBoundingClientRect();
      return !button.contains(document.elementFromPoint(left + width / 2, top + height / 2));
    }).map((button) => button.innerText)`);
    check("nothing covers the box of Cmd+K on a line with a problem", covered.length === 0, covered);
    await page.key("Enter", mod);
    check("the accepted change takes the mark away", (await page.until(`!${there("[data-diag-marker]")}`, 15_000)) && readFileSync(join(dir, "src/cycle.ts"), "utf8") === files["src/cycle.ts"].replace('  const bad: number = "TYPE_ERR";', "const bad: number = 1;"), readFileSync(join(dir, "src/cycle.ts"), "utf8"));
    await page.key("z", mod);
    check("and undo brings both back", (await page.until(there("[data-diag-marker=error]"), 15_000)) && (await poll(() => readFileSync(join(dir, "src/cycle.ts"), "utf8") === files["src/cycle.ts"])));

    const now = await get("file?path=src/cycle.ts");
    await sandbox.api("PUT", `/api/projects/${project.id}/file`, { path: "src/cycle.ts", content: now.content.replace('"TYPE_ERR"', "123"), version: now.version });
    check("a corrected file has none", await poll(async () => (await get("diagnostics?path=src/cycle.ts")).error_count === 0, 8000));
    writeFileSync(join(dir, "src/cycle.ts"), files["src/cycle.ts"]);
    check("a change made outside the app counts too", (await get("diagnostics?path=src/cycle.ts")).error_count === 1);
    check("a path outside the project is refused", (await get("diagnostics?path=../../etc/passwd").catch(() => null))?.diagnostics.length !== 1);

    await page.click("[data-panel-more]");
    await page.click("[data-panel-view=insights]");
    check("Insights has the map", await page.until(there("[data-codemap-view]")));
    check("no errors on the page", page.errors.length === 0, page.errors);
  } finally {
    rmSync(tools, { recursive: true, force: true });
  }
}
