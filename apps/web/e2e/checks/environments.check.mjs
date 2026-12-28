// A thread can work in a container or on another computer over SSH. What a project's own file wants needs a yes first.
import { chmodSync, constants, copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { tmpdir } from "node:os";
import { join } from "node:path";

const folder = mkdtempSync(join(tmpdir(), "nb-environments-"));
const docker = join(folder, "docker");
writeFileSync(join(folder, "config"), "Host *\n  User everybody\nHost dev-linux\n  HostName 192.0.2.10\n  User builder\nHost staging\n  HostName 198.51.100.20\n");

export const options = { projects: 1, threads: 1, messages: 0, env: { NB_SSH_CONFIG: join(folder, "config"), NB_DOCKER_BIN: docker } };

const MENU = "document.querySelector('[data-environment-menu]')";
const WHERE = "document.querySelector('[data-workspace-mode]')?.dataset.workspaceMode";

export default async function ({ sandbox, chrome, check }) {
  const { api, base, projects } = sandbox;
  const { project, dir } = projects[0];
  const git = (...args) => execFileSync("git", args, { cwd: dir });
  mkdirSync(join(dir, ".devcontainer"));
  writeFileSync(
    join(dir, ".devcontainer/devcontainer.json"),
    '{\n  // For everybody\n  "name": "Node", "image": "node:22", "runArgs": ["--privileged"],\n  "postCreateCommand": "echo set-up-check",\n}\n',
  );
  git("add", "-A");
  git("commit", "-qm", "devcontainer");

  const servers = [];
  const shot = async (page, name) => void (process.env.E2E_SHOTS && (await page.shot(join(process.env.E2E_SHOTS, name))));
  try {
    const places = await api("GET", `/api/projects/${project.id}/environments`);
    check("the computers with a name are found", places.ssh_hosts.map((host) => host.name).join() === "dev-linux,staging", places.ssh_hosts);
    check("a missing Docker is said with what to do", places.docker.error?.startsWith("Docker is not installed. Install"), places.docker);
    check("what the project wants to run is asked", places.devcontainer?.asks?.wants.join() === "Start from node:22,Run echo set-up-check", places.devcontainer);
    const no = await api("POST", `/api/projects/${project.id}/environments/devcontainer/agree`, { digest: "0000" }).catch((e) => e.message);
    check("a yes to something else doesn't count", String(no).includes(": 409"), no);

    const { thread } = await api("POST", `/api/projects/${project.id}/threads`, { title: "Elsewhere" });
    const page = await chrome.page(base, "desktop");
    await page.goto(`/?project=${project.id}&thread=${thread.id}`);
    await page.until("document.querySelector('[data-environment-picker]')", 15_000);
    await page.click("[data-environment-picker]");
    check("the menu names the project's container", await page.until(`${MENU}?.querySelector('[data-environment-devcontainer]') && ${MENU}.textContent.includes('Node')`));
    check("and says that Docker is missing", await page.until(`${MENU}?.querySelector('[data-environment-docker=false]')?.textContent.includes('Install Docker')`));
    check("and shows the command before anything runs", await page.until(`${MENU}?.querySelector('[data-environment-asks]')?.textContent.includes('echo set-up-check')`));
    check("and what doesn't count", await page.until(`${MENU}?.textContent.includes('Not used here: runArgs')`));
    await shot(page, "environments-menu.jpg");
    await page.key("Escape");
    check("Escape closes it", await page.until(`!${MENU}`));

    await page.click("[data-environment-picker]");
    await page.until(`${MENU}?.querySelector('[data-environment-host=dev-linux]')`);
    await page.click("[data-environment-host=dev-linux]");
    check("a thread can work on another computer", await page.until(`!${MENU} && ${WHERE} === 'ssh'`, 15_000));
    check("which its bar says", await page.until("document.querySelector('[data-environment-status=off]')?.textContent.includes('dev-linux')", 10_000));
    await page.goto(`/?project=${project.id}&thread=${thread.id}`);
    check("also after a reload", await page.until(`${WHERE} === 'ssh'`, 15_000));
    check("and what the message box says about the sandbox", await page.until("document.querySelector('[data-held-by=nobody]') && !document.querySelector('[data-sandbox-control]')"));
    await shot(page, "environments-ssh.jpg");
    await page.click("[data-environment-leave]");
    check("it can move back", await page.until(`${WHERE} === 'worktree' && !document.querySelector('[data-environment-status]')`, 15_000));
    check("to the sandbox of this computer", await page.until("document.querySelector('[data-sandbox-control]') && !document.querySelector('[data-held-by]')"));

    // The person started something in the thread's copy, outside of NB Code. In a container the agent could change what it runs.
    const { thread: own } = await api("GET", `/api/threads/${thread.id}/state`);
    writeFileSync(join(folder, "serve.mjs"), 'console.log("ready"); setInterval(() => {}, 1000);\n');
    const serve = async () => {
      const server = spawn(process.execPath, [join(folder, "serve.mjs")], { cwd: own.worktree_path, stdio: ["ignore", "pipe", "inherit"] });
      servers.push(server);
      await once(server.stdout, "data");
      return server;
    };
    const served = await serve();
    const intoContainer = async () => {
      if (!(await page.ev(`Boolean(${MENU})`))) await page.click("[data-workspace-mode] [data-environment-picker]");
      await page.until(`${MENU}?.querySelector('[data-environment-option=container]')`);
      await page.click("[data-environment-option=container]");
    };
    const question = "document.querySelector('[data-only-in-container]')?.closest('[role=dialog]')";
    // An app that was opened from the thread's own terminal would close with that. On Linux an app is known by what it draws with.
    if (process.platform === "darwin") {
      const app = join(folder, "Editor.app/Contents/MacOS/Editor");
      mkdirSync(join(app, ".."), { recursive: true });
      copyFileSync(process.execPath, app, constants.COPYFILE_FICLONE);
      // Without one, a new terminal first asks how it should be set up.
      writeFileSync(join(sandbox.home, ".zshrc"), "");
      const terminal = `/api/projects/${project.id}/terminal/ws?session=editor&cols=80&rows=24&thread_id=${thread.id}&cwd=${encodeURIComponent(own.worktree_path)}`;
      const typed = JSON.stringify({ type: "input", data: `'${app}' '${join(folder, "serve.mjs")}'\r` });
      await page.ev(`(() => { window.__out = ""; const s = window.__shell = new WebSocket(${JSON.stringify(terminal)}, ["nb-code", ${JSON.stringify(`nb-key.${sandbox.key}`)}]); s.binaryType = "arraybuffer";
        s.onmessage = (e) => { if (typeof e.data !== "string") window.__out += new TextDecoder().decode(e.data); };
        s.onopen = () => s.send(${JSON.stringify(typed)}); })()`);
      if (!(await page.until("/^ready/m.test(window.__out)", 15_000))) throw new Error(`the app didn't start: ${await page.ev("window.__out")}`);
      // Which computers are online is known only after the refusal is there, and makes the menu longer.
      await page.ev(`(() => { const real = window.fetch, late = new Promise((go) => { window.__online = () => { window.fetch = real; go(); }; });
        window.fetch = async (...a) => { if (String(a[0]?.url ?? a[0]).includes("/tailscale")) await late; return real(...a); }; })()`);
      await intoContainer();
      const refused = `${MENU}?.textContent.match(/This was opened from this chat and would close with it: Editor \\((\\d+)\\)\\. Save your work there/)?.[1]`;
      check("an app that would close with the thread's terminal keeps the thread here", (await page.until(refused, 15_000)) && (await page.ev(`${WHERE} === 'worktree' && !${question}`)), await page.ev(`${MENU}?.textContent`));
      const online = `${MENU}?.textContent.includes('show whether they are online')`;
      const early = await page.ev(online);
      await page.ev("window.__online()");
      check("which computers are online comes later", !early && (await page.until(online, 15_000)));
      const inSight = "(() => { const why = document.querySelector('[data-environment-menu] [role=alert]').getBoundingClientRect(), menu = document.querySelector('[data-environment-menu]').getBoundingClientRect(); return why.top >= menu.top && why.bottom <= menu.bottom; })()";
      check("where the person sees it, however long the menu is", await page.until(inSight, 2000));
      await shot(page, "environments-app-open.jpg");
      const pid = Number(await page.ev(refused));
      if (!(pid > 1)) throw new Error("the refusal names no app");
      const { terminals } = await api("GET", `/api/projects/${project.id}/terminals`);
      check("and nothing was closed", terminals.some((it) => it.id === "editor" && it.running === "Editor") && process.kill(pid, 0), terminals);
      process.kill(pid);
      await page.key("Escape");
      await page.until(`!${MENU}`);
    }
    await intoContainer();
    check("moving names what still runs in its folder", await page.until(`${question}?.textContent.includes('node serve.mjs (${served.pid})')`, 15_000), await page.ev(`${question}?.textContent`));
    check("and asks about just that", await page.ev(`${question}.textContent.includes('Move it anyway?') && ${question}.querySelector('[data-lose-anyway]').textContent === 'Move anyway'`));
    await shot(page, "environments-still-runs.jpg");
    await page.key("Escape");
    check("Escape is a no, which leaves the thread here", (await page.until(`!${question}`)) && (await page.ev(`${WHERE} === 'worktree'`)), await page.ev(WHERE));
    check("and the menu says what to end", await page.until(`${MENU}?.textContent.includes('node serve.mjs')`));
    await page.key("Escape");
    check("then Escape closes the menu", await page.until(`!${MENU}`));
    await intoContainer();
    await page.until(question, 15_000);
    const later = await serve();
    await page.click("[data-lose-anyway]");
    check("a yes doesn't count for what began after the question, so that is asked about too", await page.until(`${question}?.textContent.includes('node serve.mjs (${later.pid})') && ${question}.textContent.includes('(${served.pid})')`, 15_000), await page.ev(`${question}?.textContent`));
    await page.click("[data-lose-anyway]");
    check("a thread can work in a container", await page.until("document.querySelector('[data-environment-status]')?.textContent.includes('Container')", 15_000));
    check("what the person started goes on, and the thread says so", (await page.until(`document.body.textContent.includes("This still runs on this computer and works with the chat's folder: node serve.mjs")`, 10_000)) && served.exitCode === null && served.signalCode === null);
    servers.forEach((server) => server.kill());
    check("which holds its agent, as the message box says", await page.until("document.querySelector('[data-held-by=container]') && !document.querySelector('[data-sandbox-control]')"));
    // From here on there is a Docker without any containers.
    writeFileSync(docker, '#!/bin/sh\n[ "$1" = version ] && echo 29.0.0 && exit\necho "Error: No such container" >&2\nexit 1\n');
    chmodSync(docker, 0o755);
    await api("POST", `/api/threads/${thread.id}/send`, { content: "Hello" });
    check("a reply waits for the yes", await page.until("document.querySelector('[data-environment-status=asks]')", 15_000));
    check("and says so", await page.until("document.querySelector('[data-turn-failure=place]')?.textContent.includes('needs your approval')", 15_000));
    await page.click("[data-environment-status]");
    await page.until(`${MENU}?.querySelector('[data-environment-agree]')`);
    await shot(page, "environments-asks.jpg");
    await page.click("[data-environment-agree]");
    check("Allow is enough", await page.until(`${MENU} && !${MENU}.querySelector('[data-environment-asks]')`, 10_000));
    await page.key("Escape");

    // And now it isn't running.
    writeFileSync(docker, "#!/bin/sh\nexit 1\n");
    await api("POST", `/api/threads/${thread.id}/send`, { content: "Again" });
    check("a stopped Docker is said too", await page.until("[...document.querySelectorAll('[data-turn-failure=place]')].pop()?.textContent.includes('not running. Start it')", 15_000));
    await page.until("document.querySelector('[data-environment-status=error]')", 10_000);
    await shot(page, "environments-error.jpg");

    await page.click("[data-thread-worktree-bar] [aria-label='Discard worktree']");
    check("discarding its copy keeps its place", await page.until("document.querySelector('[data-worktree-discard-confirm]')?.closest('[role=dialog]').textContent.includes('in the place where it works now')", 10_000));
    await page.click("[data-worktree-discard-confirm]");
    check("which the bar above it says", await page.until("document.querySelector('[data-place-bar] [data-environment-status]')?.textContent.includes('Container')", 15_000));
    await shot(page, "environments-no-copy.jpg");
    await api("POST", `/api/threads/${thread.id}/send`, { content: "Once more" });
    check("and its next message makes a new one", await page.until("document.querySelector('[data-thread-worktree-bar] [data-environment-status]')", 15_000));

    // Its last commits can't be fetched without Docker, so only the person can let go of them.
    const inside = "document.querySelector('[data-thread-worktree-bar] [data-environment-status]')?.textContent.includes('Container')";
    const asked = "document.querySelector('[data-only-in-container]')";
    mkdirSync(join(sandbox.home, "containers"), { recursive: true });
    writeFileSync(join(sandbox.home, "containers", `${thread.id}.json`), "{}");
    await page.click("[data-environment-leave]");
    check("moving asks before commits are lost", await page.until(`${asked}?.textContent.includes('gone with the container')`, 15_000));
    await shot(page, "environments-lose.jpg");
    await page.key("Escape");
    check("a no moves nothing", (await page.until(`!${asked}`)) && (await page.ev(inside)));
    await page.click("[data-environment-leave]");
    await page.until(asked, 15_000);
    await page.click("[data-lose-anyway]");
    check("a yes moves it", await page.until(`!${asked} && document.querySelector('[data-thread-worktree-bar]') && !document.querySelector('[data-environment-status]')`, 15_000));

    await page.click("[data-open-settings]");
    await page.until("document.querySelector('[data-settings-tab=harness]')", 10_000);
    await page.click("[data-settings-tab=harness]");
    await page.until("document.querySelector('[data-environment-default=local]')", 10_000);
    await page.ev("document.querySelector('[data-environment-default]').scrollIntoView({ block: 'center' })");
    await page.ev("[...document.querySelectorAll('[data-environment-default] button')].find((one) => one.textContent === 'Container').click()");
    check("a project's new threads can start in a container", await page.until("document.querySelector('[data-environment-default=container]')", 10_000));
    await shot(page, "environments-settings.jpg");
    const next = await api("POST", `/api/projects/${project.id}/threads`, { title: "Next" });
    check("and then do", next.thread.runs_on === "container" && Boolean(next.thread.worktree_path), next.thread.runs_on);

    // On Windows neither works yet, and the daemon says so there.
    const says = "Containers and SSH don't work here yet.";
    const windows = await chrome.page(base, "desktop");
    const answer = `const ask = window.fetch; window.fetch = async (...call) => {
      const reply = await ask(...call);
      if (!String(call[0]).endsWith("/environments") && !String(call[0]).includes("/environments?")) return reply;
      return Response.json({ ...(await reply.json()), not_here: ${JSON.stringify(says)}, default: { kind: "local" } });
    };`;
    await windows.send("Page.addScriptToEvaluateOnNewDocument", { source: answer });
    await windows.goto(`/?project=${project.id}&thread=${thread.id}`);
    await windows.until("document.querySelector('[data-environment-picker]')", 15_000);
    await windows.click("[data-environment-picker]");
    check("where neither works, the menu says only that", await windows.until(`${MENU}?.textContent === ${JSON.stringify(says)} && !${MENU}.querySelector('button, input')`));
    await shot(windows, "environments-not-here.jpg");
    await windows.key("Escape");
    await windows.click("[data-open-settings]");
    await windows.until("document.querySelector('[data-settings-tab=harness]')", 10_000);
    await windows.click("[data-settings-tab=harness]");
    const offered = "[...document.querySelectorAll('[data-environment-default] button')].map((one) => one.textContent).join()";
    check("and neither is offered for new threads", await windows.until(`${offered} === 'This folder,Separate copy' && document.body.textContent.includes(${JSON.stringify(says)})`, 10_000), await windows.ev(offered));
    await windows.ev("document.querySelector('[data-environment-default]').scrollIntoView({ block: 'center' })");
    await shot(windows, "environments-not-here-settings.jpg");

    const phone = await chrome.page(base, "phone");
    await phone.goto(`/?project=${project.id}&thread=${next.thread.id}`);
    await phone.until("document.querySelector('[data-environment-status]')", 15_000);
    await phone.click("[data-environment-status]");
    await phone.until(`${MENU}?.querySelector('[data-environment-host=staging]')`);
    const fits = await phone.ev(`(() => { const box = ${MENU}.getBoundingClientRect(); return box.left >= 0 && box.right <= innerWidth; })()`);
    check("the menu fits on a phone", fits);
    const bar = await phone.ev("[...document.querySelectorAll('[data-thread-worktree-bar], [data-thread-worktree-bar] button')].every((one) => { const box = one.getBoundingClientRect(); return box.left >= 0 && box.right <= innerWidth; })");
    check("and so does everything in the bar above it", bar);
    await shot(phone, "environments-phone.jpg");
    check("no page errors", page.errors.length + phone.errors.length + windows.errors.length === 0, [...page.errors, ...phone.errors, ...windows.errors].join("; "));
  } finally {
    servers.forEach((server) => server.kill());
    rmSync(folder, { recursive: true, force: true });
  }
}
