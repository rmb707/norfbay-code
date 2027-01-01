// A sandbox NB Code with made-up projects, for the demo's data and for store screenshots:
//   node apps/mobile/demo/world.mjs [port]     starts it and leaves it running until Ctrl-C (default 7431)
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { fileURLToPath } from "node:url";
import { startSandbox } from "../../web/e2e/sandbox.mjs";

const TILES = `The map now draws from tiles kept on the phone, so it works without signal.

- A region is about **48 MB**, saved once
- Tiles older than 30 days are fetched again when there is a connection

\`\`\`ts
export async function tile(z: number, x: number, y: number) {
  const kept = await store.get(\`\${z}/\${x}/\${y}\`);
  return kept ?? fetchAndKeep(z, x, y);
}
\`\`\`

| Check | Result |
| --- | --- |
| Types | ok |
| Tests | 42 passed |

To finish I need to build the tile index once.`;

const SLOPE = `I can draw the elevation under the map. The route already has a height for every point, so nothing new has to be fetched.

Here is how the day looks:

| Section | Climb | Steepest |
| --- | --- | --- |
| Car park to the lake | 210 m | 9% |
| Lake to the saddle | 480 m | 24% |
| Saddle to the hut | 130 m | 12% |

What I would build:

- A chart under the map that follows your finger
- Sections over 20% in orange, so you see them coming
- The climb that is left, next to the distance

One thing first:

Should the heights be in metres or in feet?`;

const DARK = `Done. The timer follows the phone's setting, and the digits stay readable at arm's length.

\`\`\`css
@media (prefers-color-scheme: dark) {
  .timer  { background: #101014; color: #ffd9a0; }
  .digits { font-size: 28vw; font-weight: 600; }
}
\`\`\`

| Check | Result |
| --- | --- |
| Contrast | 12:1 |
| Battery, one night | 3% |
| Tests | 18 passed |

- Contrast 12:1, also for the small labels
- The screen dims after a minute and wakes when you touch it
- The alarm still shows in full brightness`;

const PROJECTS = [
  {
    title: "Trail Maps",
    threads: [
      { title: "Offline tiles for the map", talk: ["Make the map work without signal on a hike.", TILES] },
      { title: "Elevation profile under the route", talk: ["Show how steep the route is.", SLOPE] },
      { title: "Share a route as a link", talk: ["Let me send a route to a friend.", "Routes have a link now. It opens in the app, or as a map on the web."] },
      { title: "Smaller download", talk: ["The app is 90 MB. Why?", "Two fonts nobody uses and the old map icons. Without them it is 41 MB."] },
    ],
  },
  {
    title: "Bread Timer",
    threads: [
      { title: "Dark mode for the timer screen", talk: ["The timer is too bright in the morning. Add a dark mode.", DARK] },
      { title: "A softer alarm", talk: ["The alarm is harsh. Make it gentler.", "I replaced the beep with a rising two-note chime that gets louder over 10 seconds."] },
      { title: "Two loaves at once", talk: ["I often bake two loaves.", "You can start a second timer while the first one runs. Each has its own name and colour."] },
    ],
  },
  {
    title: "Reading List",
    threads: [
      { title: "Import books from a CSV file", talk: ["Let me import my old list.", "Import works for CSV files with a title and an author column. Duplicates are skipped."] },
      { title: "Covers load slowly", talk: ["The covers take ages.", "They are made smaller once and kept. The list opens in 0.3 seconds, before it took 2.1."] },
    ],
  },
];

/** The file the agent changed, as it was and as it is. */
const MAP_BEFORE = `import { fetchTile } from "./net";

export const zoom = 12;

export async function tile(z: number, x: number, y: number) {
  return fetchTile(z, x, y);
}

export function visible(zoom: number) {
  return zoom >= 8 && zoom <= 17;
}
`;
const MAP_AFTER = `import { fetchTile } from "./net";
import { store } from "./store";

export const zoom = 12;
export const offline = true;
const DAYS_KEPT = 30;

export async function tile(z: number, x: number, y: number) {
  const key = \`\${z}/\${x}/\${y}\`;
  const kept = await store.get(key);
  if (kept && kept.days < DAYS_KEPT) return kept.image;
  const image = await fetchTile(z, x, y);
  await store.put(key, image);
  return image;
}

export function visible(zoom: number) {
  return zoom >= 8 && zoom <= 17;
}
`;

const MODEL = "sample-model";
const APPROVAL = { tool: "run_command", args: { command: "npm run build:tiles" }, reason: "Build the tile index: npm run build:tiles" };

/** The sandbox with the made-up projects. `approval` is the thread that waits for a yes, `question` the one that asks. */
export async function startWorld(port = 7431, options = {}) {
  const sandbox = await startSandbox({ port, projects: 0, messages: 0, ...options });
  // Names that mean something on a screenshot.
  await sandbox.api("POST", "/api/settings/providers", {
    id: "mock", display_name: "Sample agent", driver: "open_ai_compat", enabled: true, base_url: `http://127.0.0.1:${port + 1}/v1`, default_model: MODEL, allowed_models: [MODEL],
  });
  const projects = [];
  for (const { title, threads } of PROJECTS) {
    const dir = join(sandbox.root, "work", title.toLowerCase().replaceAll(" ", "-"));
    mkdirSync(join(dir, "src"), { recursive: true });
    writeFileSync(join(dir, "README.md"), `# ${title}\n`);
    writeFileSync(join(dir, "src/map.ts"), MAP_BEFORE);
    const git = (...args) => execFileSync("git", ["-C", dir, ...args], { stdio: "ignore" });
    git("init", "-qb", "main");
    git("config", "user.name", "Demo");
    git("config", "user.email", "demo@example.com");
    git("add", ".");
    git("commit", "-qm", "Start");
    writeFileSync(join(dir, "src/map.ts"), MAP_AFTER);
    const made = await sandbox.api("POST", "/api/projects", { title, workspace_root: dir, default_provider: "mock", default_model: MODEL, master_enabled: false });
    const project = made.project ?? made;
    const list = [];
    for (const { title: thread, talk } of threads) {
      const answer = await sandbox.api("POST", `/api/projects/${project.id}/threads`, { title: thread, provider_id: "mock", model: MODEL });
      list.push({ ...(answer.thread ?? answer), talk });
    }
    projects.push({ ...project, threads: list });
  }
  const db = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"));
  db.exec("PRAGMA busy_timeout=5000; BEGIN");
  const add = db.prepare("INSERT INTO timeline_items (id, project_id, epoch_id, thread_id, role, content, metadata_json, tokens_in, tokens_out, provider_id, model, latency_ms, created_at) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)");
  let minute = Date.now() - 3 * 3_600_000;
  for (const project of projects) {
    const epoch = db.prepare("SELECT id FROM epochs WHERE project_id=? ORDER BY epoch_number DESC").get(project.id).id;
    for (const thread of project.threads) {
      thread.talk.forEach((text, i) => {
        const mine = i % 2 === 0;
        const meta = mine ? {} : { duration_ms: 42_000, tool_calls: 1, tools: [{ id: `t_${thread.id}`, name: "read_file", arguments: "{\"path\":\"src/map.ts\"}", output: "export const zoom = 12;", status: "done" }] };
        add.run(`demo_${thread.id}_${i}`, project.id, epoch, thread.id, mine ? "user" : "assistant", text, JSON.stringify(meta), mine ? 0 : 1800, mine ? 0 : 240, mine ? null : "mock", mine ? null : MODEL, mine ? null : 42_000, new Date((minute += 4 * 60_000)).toISOString());
      });
    }
  }
  db.exec("COMMIT");
  const [first, question] = projects[0].threads;
  /** Puts the request for a yes into the first thread, as an agent that wants to run a command does. */
  const askToRun = (id = "appr_demo") => {
    const open = new DatabaseSync(join(sandbox.home, "nb-code.sqlite"));
    open.exec("PRAGMA busy_timeout=5000");
    open.prepare("INSERT INTO approvals (id, project_id, thread_id, tool_name, canonical_args_json, call_digest, reason, status, created_at) VALUES (?,?,?,?,?,?,?,'pending',?)")
      .run(id, projects[0].id, first.id, APPROVAL.tool, JSON.stringify(APPROVAL.args), `digest_${id}`, APPROVAL.reason, new Date().toISOString());
    open.close();
    return id;
  };
  db.close();
  askToRun();
  // What the daemon didn't write itself is read when it starts.
  await sandbox.restart("SIGTERM");
  return Object.assign(sandbox, { world: projects, approval: first, question, askToRun });
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const sandbox = await startWorld(Number(process.argv[2] ?? 7431));
  console.log(`${sandbox.base}  home ${sandbox.home}`);
  for (const signal of ["SIGINT", "SIGTERM"]) process.on(signal, async () => { await sandbox.close(); process.exit(0); });
}
