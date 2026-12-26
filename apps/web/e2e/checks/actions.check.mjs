// A project's own commands: agreeing to one, its web server, and a separate copy that sets itself up and tidies up.
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DIALOG, poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 3, messages: 0 };

export default async function ({ sandbox, chrome, check }) {
  const { project, dir, threads } = sandbox.projects[0];
  const port = sandbox.port + 11;
  const write = (name, value) => writeFileSync(join(dir, name), typeof value === "string" ? value : JSON.stringify(value, null, 2));
  const git = (...args) => execFileSync("git", ["-c", "user.name=T", "-c", "user.email=t@example.com", ...args], { cwd: dir, stdio: "pipe" });
  const answers = () => fetch(`http://127.0.0.1:${port}/`).then((r) => r.ok, () => false);
  const page = await chrome.page(sandbox.base);
  const open = (thread) => page.goto(`/?project=${project.id}&thread=${thread.id}`);
  const press = async (label, scope = DIALOG) => {
    const mark = `(() => { document.querySelectorAll("[data-press]").forEach((e) => e.removeAttribute("data-press"));
      const found = [...(${scope}?.querySelectorAll("button:enabled") ?? [])].find((b) => (b.ariaLabel || b.innerText).trim() === ${JSON.stringify(label)});
      found?.setAttribute("data-press", ""); return Boolean(found); })()`;
    if (!(await page.until(mark, 10_000))) throw new Error(`there is no button "${label}"`);
    await page.click("[data-press]");
  };
  const palette = async (text) => {
    await page.key("k", "m");
    await page.until(DIALOG);
    await page.type(text);
    await page.until(`${DIALOG}?.innerText.toLowerCase().includes(${JSON.stringify(text.toLowerCase())})`);
    await page.key("Enter");
  };
  const dialogSays = (text) => page.until(`${DIALOG}?.innerText.includes(${JSON.stringify(text)})`, 10_000);
  const strip = (text) => page.until(`[...document.querySelectorAll("[data-action-strip]")].some((e) => e.innerText.includes(${JSON.stringify(text)}))`, 20_000);
  const note = (status) => page.until(`document.querySelector("[data-run-note=${status}]")`, 20_000);

  // Without a file, what the project already has is offered.
  write("server.mjs", `import http from "node:http";\nhttp.createServer((q, r) => { r.setHeader("content-type", "text/html"); r.end("<h1>Shop</h1>"); }).listen(${port}, "127.0.0.1", () => console.log("Local: http://127.0.0.1:${port}/"));\n`);
  write("package.json", { scripts: { dev: "node server.mjs", prepare2: "echo ready > made.txt; echo Installed 12 packages" } });
  await open(threads[0]);
  await palette("Actions");
  check("a project without a file offers what its package.json has", await dialogSays("Found in package.json"));
  await press("Run App");
  check("the first run shows exactly what it does", await dialogSays("node server.mjs"));
  check("and nothing has started before the answer", !(await answers()));
  await press("Run it");
  check("its web server says where it answers", await strip(`Running at 127.0.0.1:${port}`));
  check("and it does", await answers());
  await press("Stop App", "document");
  check("stopping it leaves nothing behind", (await strip("Stopped")) && (await poll(async () => !(await answers()))));

  // A file of its own: name the setup, bring a file along, clean up at the end.
  write("nb.json", {
    copy: [".env"],
    agent: { effort: "low" },
    actions: { setup: "npm run prepare2", cleanup: "echo cleaned >> \"$NB_PROJECT_ROOT/cleaned.txt\"" },
  });
  write(".gitignore", ".env\nmade.txt\ncleaned.txt\n");
  write(".env", "KEY=1\n");
  git("add", "nb.json", "package.json", ".gitignore", "server.mjs");
  git("commit", "-m", "actions");
  await palette("Actions");
  check("settings in the file are offered, not taken", await dialogSays("low effort"));
  await press("Use them");
  const effort = async () => (await sandbox.api("GET", `/api/threads/${threads[0].id}/state`)).project.default_effort;
  check("and used when asked", (await page.until(`!${DIALOG}?.innerText.includes("suggests")`)) && (await effort()) === "low", await effort());
  await page.key("Escape");

  const copy = (await sandbox.api("POST", `/api/threads/${threads[0].id}/worktree/enable`, {})).thread.worktree_path;
  check("a new copy gets the files it needs", readFileSync(join(copy, ".env"), "utf8") === "KEY=1\n");
  check("and says that it isn't set up yet", await note("waiting"));
  await page.click(".nb-composer-input");
  await page.type("Add a page about shipping");
  await page.key("Enter");
  check("the first message asks for the command", await page.until(`document.querySelector("[data-question-option]") && document.body.innerText.includes("npm run prepare2")`, 10_000));
  check("shown as a command", await page.ev(`document.querySelector('[data-question] pre[aria-label="Command"]')?.innerText.startsWith("npm run prepare2")`));
  check("which hasn't run", !existsSync(join(copy, "made.txt")));
  await page.click('[data-question-option="0"]');
  check("the setup is shown in the conversation", await note("ok"));
  check("the agent answers after it", (await page.until(`document.querySelector('article[aria-label^="Reply"]')`, 15_000)) && existsSync(join(copy, "made.txt")));

  // Agreed to once, it runs by itself in the next copy. A change asks again.
  const second = (await sandbox.api("POST", `/api/threads/${threads[1].id}/worktree/enable`, {})).thread.worktree_path;
  check("the next copy sets itself up", await poll(() => existsSync(join(second, "made.txt")), 15_000));
  write("package.json", { scripts: { prepare2: "echo changed > made.txt; echo No such package; exit 4" } });
  git("commit", "-am", "change what the setup does");
  await open(threads[2]);
  const third = (await sandbox.api("POST", `/api/threads/${threads[2].id}/worktree/enable`, {})).thread.worktree_path;
  check("a changed script asks again", (await note("waiting")) && !existsSync(join(third, "made.txt")));
  await press("Run it", `document.querySelector("[data-run-note]")`);
  check("with what it does now", await dialogSays("echo changed > made.txt"));
  await press("Run it");
  check("a failure is shown with its output", (await note("failed")) && (await page.until(`document.querySelector("[data-run-note=failed]").innerText.includes("No such package")`)));

  await sandbox.api("POST", `/api/threads/${threads[0].id}/worktree/discard`, {});
  check("the cleanup runs before the copy goes", !existsSync(copy) && readFileSync(join(dir, "cleaned.txt"), "utf8") === "cleaned\n");

  // A key of the project reaches its commands, and nothing that agents or this page can read.
  const secret = "sk-test-0815-4711";
  write("nb.json", { actions: { show: "echo \"the key is $SHOP_TEST_KEY.\"" } });
  await open(threads[1]);
  await palette("Actions");
  await press("Add a key");
  await page.type("shop test-key");
  await page.key("Tab");
  await page.type(secret);
  if (process.env.E2E_SHOTS) await page.shot(join(process.env.E2E_SHOTS, "project-keys.jpg"));
  await page.key("Enter");
  check("a key gets the name of a variable", await page.until(`document.querySelector("[data-project-keys] li")?.innerText.replace(/\\s+/g, " ") === "SHOP_TEST_KEY Saved"`, 10_000), await page.ev(`document.querySelector("[data-project-keys]")?.innerText`));
  check("and its value never comes back", !JSON.stringify(await sandbox.api("GET", `/api/projects/${project.id}/keys`)).includes(secret) && !(await page.ev("document.documentElement.outerHTML")).includes(secret));
  await page.key("Escape");
  await open(threads[2]);
  await sandbox.api("POST", `/api/threads/${threads[2].id}/worktree/discard`, {}).catch(() => null);
  const root = await sandbox.api("GET", `/api/projects/${project.id}/actions`);
  const show = root.actions.find((one) => one.id === "show");
  await sandbox.api("POST", `/api/projects/${project.id}/actions/run`, { thread_id: null, action: "show", digest: show.digest });
  let said = "";
  await poll(async () => {
    const run = await sandbox.api("GET", `/api/projects/${project.id}/actions/for-agent?action=show`);
    said = run.output;
    return run.status === "ok";
  }, 15_000);
  check("agents see its name in what a command prints", said.includes("the key is [REDACTED:SHOP_TEST_KEY]."), said);
  await palette("Actions");
  await press("Delete SHOP_TEST_KEY");
  check("it asks before it deletes one", await dialogSays("Delete it for good?"));
  await press("Delete");
  check("and it can be taken away", await page.until(`document.querySelector("[data-project-keys]") && !document.querySelector("[data-project-keys] li")`, 10_000));
}
