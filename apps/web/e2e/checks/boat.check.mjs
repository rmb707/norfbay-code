// A thread whose agent works on a rented machine. A folder of this computer plays the machine.
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const testing = join(import.meta.dirname, "../../../../crates/nb-daemon/src/away/testing");
const rented = mkdtempSync(join(tmpdir(), "nb-boat-"));

export const options = { projects: 1, threads: 1, messages: 0, env: { NB_BOAT_SCRIPT: join(rented, "boat.py") } };

export default async function ({ sandbox, chrome, check }) {
  const { api, base, home, projects } = sandbox;
  mkdirSync(join(rented, "machines"));
  writeFileSync(join(rented, "boat.py"), readFileSync(join(testing, "boat.py"), "utf8").replace("MODELS", base));
  for (const folder of [rented, join(home, ".local/bin")]) {
    mkdirSync(folder, { recursive: true });
    writeFileSync(join(folder, "claude"), readFileSync(join(testing, "claude.py")), { mode: 0o755 });
  }
  await api("POST", "/api/settings/providers", { id: "nova", display_name: "Claude", driver: "claude_cli", enabled: true, binary_path: join(home, ".local/bin/claude"), default_model: "claude-nova-9", allowed_models: ["claude-nova-9"] });
  const { project, dir } = projects[0];
  const made = await api("POST", `/api/projects/${project.id}/threads`, { title: "Build it", provider_id: "nova", model: "claude-nova-9" });
  const thread = made.thread ?? made;
  const page = await chrome.page(base, "desktop");
  await page.goto(`/?project=${project.id}&thread=${thread.id}`);
  const send = async (text) => { await page.click(".nb-composer-input"); await page.type(text); await page.click("[data-send-button]"); };
  const shows = (text, ms = 30_000) => page.until(`document.querySelector('[data-timeline-scroll]')?.innerText.includes(${JSON.stringify(text)})`, ms);
  const idle = () => page.until("!document.querySelector('[data-stop-turn-btn]')", 15_000);
  const machines = () => readdirSync(join(rented, "machines"));

  const phone = await chrome.page(base, "phone");
  await phone.goto(`/?project=${project.id}&thread=${thread.id}`);
  await phone.until(`document.querySelector('[data-workspace-mode-option="boat"]') && document.querySelector('[data-environment-picker]')`, 15_000);
  const places = await phone.ev("(() => { const box = document.querySelector('[data-workspace-mode]').getBoundingClientRect(); return [Math.round(box.left), Math.round(box.right), innerWidth]; })()");
  check("every place fits side by side on a phone", places[0] >= 0 && places[1] <= places[2], places);

  await page.click('[data-workspace-mode-option="boat"]');
  check("a new thread can work on Boat", await page.until("document.querySelector('[data-boat-place]')?.textContent.includes('Boat')", 10_000));
  check("which gives it a copy of its own", await page.until("document.querySelector('[data-workspace-mode]')?.dataset.workspaceMode === 'boat'"));
  check("and rents nothing yet", machines().length === 0, machines());

  await send("run: echo made on Boat > made.txt; echo the key is $ANTHROPIC_AUTH_TOKEN");
  check("the agent works there and answers here", await shows("the key is theirs"));
  await idle();
  check("on one machine", machines().length === 1, machines());
  check("what it made is in the thread's copy", await page.until("document.querySelector('[data-worktree-summary]')?.textContent.includes('1 file not committed')", 15_000));
  const { worktree_path: copy } = (await api("GET", `/api/threads/${thread.id}/state`)).thread;
  check("and not in the project", existsSync(join(copy, "made.txt")) && !existsSync(join(dir, "made.txt")));

  await page.click('[data-boat-move="here"]');
  check("it can move back", await page.until("!document.querySelector('[data-boat-place]')", 10_000));
  await send("run: cat made.txt; echo the key is $ANTHROPIC_AUTH_TOKEN.");
  check("then it goes on here, knowing what was said there", await shows("1 before. made on Boat"));
  await idle();
  check("without the machine", !(await page.ev("document.querySelector('[data-timeline-scroll]').innerText.includes('the key is theirs.')")));
  check("no page errors", page.errors.length === 0, page.errors.join("; "));
  rmSync(rented, { recursive: true, force: true });
}
