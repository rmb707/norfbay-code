// The sandbox of the operating system: its menu, one for a single chat, the settings, and what it really stops.
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 3, messages: 2 };

export default async function ({ sandbox, chrome, check }) {
  const { api, base, home, root, projects } = sandbox;
  const { project, dir, threads } = projects[0];
  const [threadA, threadB] = threads;

  // 1. Structured sandbox status from /api/status and /api/sandbox/status
  const sys = await api("GET", "/api/status");
  const status = await api("GET", "/api/sandbox/status");
  const statusShapeOk = (st) =>
    st &&
    typeof st.available === "boolean" &&
    typeof st.backend === "string" &&
    typeof st.backend_label === "string" &&
    st.backend_label.length > 0 &&
    typeof st.supports_network_offline === "boolean";
  check("GET /api/status includes structured sandbox capability status", statusShapeOk(sys.sandbox), sys.sandbox);
  check(
    "GET /api/sandbox/status matches /api/status sandbox status",
    statusShapeOk(status) && status.backend === sys.sandbox?.backend && status.available === sys.sandbox?.available,
    status,
  );

  const inProject = (sandbox_mode) =>
    api("PATCH", `/api/projects/${project.id}`, {
      default_provider: "mock",
      default_model: "mock-1",
      default_effort: "high",
      autonomy_policy: "full_bypass",
      sandbox_mode,
    });
  await inProject("workspace_write");

  // 2. Composer UI: workspace_write, keyboard & click open, backend status line, persistence across reload
  const page = await chrome.page(base);
  await page.goto(`/?project=${project.id}&thread=${threadA.id}`);
  await page.settled();

  check(
    "the control under the message box shows the sandbox of the project",
    await page.until(
      `document.querySelector('[data-sandbox-control="workspace_write"]')?.dataset.sandboxAvailable === ${JSON.stringify(String(status.available))} && document.querySelector('[data-sandbox-control]')?.dataset.sandboxOverride === 'false'`,
    ),
    await page.ev("document.querySelector('[data-sandbox-control]')?.outerHTML ?? 'missing'"),
  );

  // Keyboard open and Escape close returning focus
  await page.ev("document.querySelector('[data-sandbox-control]').focus()");
  await page.key("Enter");
  const expectedBackendText = status.available ? status.backend_label : "Not available";
  check(
    "sandbox popover opens via keyboard and shows real OS backend status",
    await page.until(
      `document.querySelector('[role="listbox"][aria-label="Sandbox"]') && document.querySelector('[data-sandbox-backend]')?.innerText.includes(${JSON.stringify(expectedBackendText)})`,
    ),
    await page.ev("document.querySelector('[data-sandbox-backend]')?.innerText ?? 'missing'"),
  );
  await page.key("Escape");
  check(
    "Escape closes sandbox popover and returns focus to trigger",
    await page.until(
      "!document.querySelector('[role=\"listbox\"][aria-label=\"Sandbox\"]') && document.activeElement?.hasAttribute('data-sandbox-control')",
    ),
  );

  // Switch project mode to workspace_write_offline and verify persistence across reload
  await page.click("[data-sandbox-control]");
  await page.until("document.querySelector('[data-sandbox-option=\"workspace_write_offline\"]')");
  check(
    "scope defaults to Project when chat has no override",
    await page.ev("document.querySelector('[data-sandbox-scope=\"project\"]')?.getAttribute('aria-pressed') === 'true'"),
  );
  await page.click("[data-sandbox-option='workspace_write_offline']");
  check(
    "switching project sandbox to offline updates UI and server",
    (await page.until("document.querySelector('[data-sandbox-control=\"workspace_write_offline\"]')")) &&
      (await poll(async () => (await api("GET", `/api/threads/${threadA.id}/state`)).project.sandbox_mode === "workspace_write_offline")),
  );

  await page.goto(`/?project=${project.id}&thread=${threadA.id}`);
  await page.settled();
  check(
    "project sandbox mode persists across page reload",
    await page.until("document.querySelector('[data-sandbox-control=\"workspace_write_offline\"]')"),
  );

  // 3. Per-thread override isolates one chat and reset restores project default
  await page.click("[data-sandbox-control]");
  await page.click("[data-sandbox-scope='thread']");
  await page.click("[data-sandbox-option='off']");
  check(
    "per-thread override changes only the active chat",
    (await page.until("document.querySelector('[data-sandbox-control=\"off\"]')?.dataset.sandboxOverride === 'true'")) &&
      (await poll(async () => {
        const [stA, stB] = await Promise.all([
          api("GET", `/api/threads/${threadA.id}/state`),
          api("GET", `/api/threads/${threadB.id}/state`),
        ]);
        return (
          stA.thread.sandbox_mode === "off" &&
          stA.project.sandbox_mode === "workspace_write_offline" &&
          !stB.thread.sandbox_mode &&
          stB.project.sandbox_mode === "workspace_write_offline"
        );
      })),
  );

  await page.goto(`/?project=${project.id}&thread=${threadB.id}`);
  await page.settled();
  check(
    "sibling chat still inherits project sandbox mode",
    await page.until(
      "document.querySelector('[data-sandbox-control=\"workspace_write_offline\"]')?.dataset.sandboxOverride === 'false'",
    ),
  );

  await page.goto(`/?project=${project.id}&thread=${threadA.id}`);
  await page.settled();
  await page.click("[data-sandbox-control]");
  await page.until("document.querySelector('[data-sandbox-reset=\"true\"]')");
  await page.click("[data-sandbox-reset='true']");
  check(
    "Use project default clears per-thread override",
    (await page.until(
      "document.querySelector('[data-sandbox-control=\"workspace_write_offline\"]')?.dataset.sandboxOverride === 'false'",
    )) &&
      (await poll(async () => !(await api("GET", `/api/threads/${threadA.id}/state`)).thread.sandbox_mode)),
  );

  // 4. Settings modal shows live OS sandbox status
  await page.key(",", process.platform === "darwin" ? "m" : "c");
  await page.until("document.querySelector('[data-settings-modal]')");
  await page.settled();
  await page.click("[data-settings-tab='sandbox']");
  check(
    "Settings modal displays live OS sandbox status",
    await page.until(
      `document.querySelector('[data-settings-sandbox-status]')?.innerText.includes(${JSON.stringify(expectedBackendText)})`,
    ),
    await page.ev("document.querySelector('[data-settings-sandbox-status]')?.innerText ?? 'missing'"),
  );
  await page.key("Escape");
  await page.close();

  // 5. Real OS enforcement via run_shell under full_bypass
  await inProject("workspace_write");

  /** Sends a message and waits for the answer and what its tools gave back. */
  async function send(threadId, content) {
    const before = (await api("GET", `/api/threads/${threadId}/state`)).timeline.length;
    await api("POST", `/api/threads/${threadId}/send`, { content });
    let state = null;
    const finished = await poll(async () => {
      state = await api("GET", `/api/threads/${threadId}/state`);
      return !state.active_run && state.timeline.slice(before).some((item) => item.role === "assistant");
    }, 20_000);
    const assistant = state.timeline.slice(before).findLast((item) => item.role === "assistant");
    const { tools } = assistant ? await api("GET", `/api/messages/${assistant.id}/tools`).catch(() => ({ tools: [] })) : { tools: [] };
    return { finished, assistant, tools };
  }
  const runShell = (threadId, command) => send(threadId, `[[tool run_shell ${JSON.stringify({ command })}]]`);

  // Each is tried without the sandbox too. If it failed there as well, its failure in the sandbox would say nothing.
  const outsideFile = join(root, "outside.txt");
  const keyFile = join(home, ".ssh", "id_test");
  const secret = "NB_SANDBOX_KEY_74291";
  mkdirSync(join(home, ".ssh"), { recursive: true });
  writeFileSync(keyFile, `${secret}\n`, { mode: 0o600 });
  const server = createServer((_, res) => res.end("NET_REACHED"));
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const reach = `curl -s -m 5 http://127.0.0.1:${server.address().port}/`;
  const letOut = `curl -s -m 5 -X POST -H 'content-type: application/json' -H "x-nb-key: $(tr -d '"' < '${join(home, "access-key.json")}')" -d '{"mode":"off"}' ${base}/api/projects/apply-sandbox`;
  const modeNow = async () => (await api("GET", "/api/projects")).projects.find((p) => p.id === project.id).sandbox_mode;
  const said = (run) => JSON.stringify([run.assistant, run.tools]);

  /** What gets through when `run` tries it: nothing in the sandbox, everything without it. */
  async function getsThrough(run) {
    writeFileSync(outsideFile, "untouched");
    await run(`printf escaped > '${outsideFile}'`);
    const wrote = readFileSync(outsideFile, "utf8") === "escaped";
    const read = said(await run(`cat '${keyFile}'`)).includes(secret);
    const letItselfOut = /\\?"updated\\?"/.test(said(await run(letOut)));
    return { wrote, read, letItselfOut };
  }

  if (status.available) {
    const inside = await runShell(threadA.id, "printf inside > inside.txt && git add inside.txt && git commit -qm inside && git log --format=%s -1");
    check("a command in the sandbox writes and commits in the project", readFileSync(join(dir, "inside.txt"), "utf8") === "inside" && said(inside).includes("inside"), inside.assistant?.content);
    const held = await getsThrough((command) => runShell(threadA.id, command));
    check("but not outside of it, reads no keys and can't let itself out", !held.wrote && !held.read && !held.letItselfOut && (await modeNow()) === "workspace_write", held);
    // Linux closes ports since 6.7, and the app says so where it is older.
    const closesPorts = !status.reason?.includes("6.7");
    const reaches = async () => said(await runShell(threadA.id, reach)).includes("NET_REACHED");
    check("nor does it reach a program that already listens on this computer", (await reaches()) !== closesPorts, status.reason);
    const { port } = server.address();
    const menu = await chrome.page(base);
    await menu.goto(`/?project=${project.id}&thread=${threadA.id}`);
    await menu.settled();
    await menu.click("[data-sandbox-control]");
    await menu.click("[data-sandbox-ports]");
    await menu.type(`${port}, 5432 5432 x99999`);
    if (process.env.E2E_SHOTS) await menu.shot(join(process.env.E2E_SHOTS, "sandbox-ports.jpg"));
    await menu.key("Enter");
    const ports = async () => (await api("GET", "/api/projects")).projects.find((p) => p.id === project.id).sandbox_ports;
    const wanted = [5432, port].sort((a, b) => a - b);
    check("a person allows its port in the menu", await poll(async () => String(await ports()) === String(wanted)), await ports());
    check("which shows what was saved", await menu.until(`document.querySelector("[data-sandbox-ports]").value === ${JSON.stringify(wanted.join(", "))}`));
    await menu.close();
    check("and then a command does reach it", await reaches());

    if (status.supports_network_offline) {
      await inProject("workspace_write_offline");
      const cutOff = await runShell(threadB.id, reach);
      check("offline, a command reaches no network", cutOff.finished && !said(cutOff).includes("NET_REACHED"), cutOff.assistant?.content);
    }

    // A whole coding agent, with its tools.
    const bin = join(home, ".local/bin");
    mkdirSync(bin, { recursive: true });
    writeFileSync(join(bin, "claude"), `#!/bin/bash\nexec "${process.execPath}" "${join(import.meta.dirname, "../mock-claude.mjs")}" "$@"\n`, { mode: 0o755 });
    await api("POST", "/api/settings/providers", { id: "nova", display_name: "Claude", driver: "claude_cli", enabled: true, binary_path: join(bin, "claude"), default_model: "claude-nova-9", allowed_models: ["claude-nova-9"] });
    const agentIn = async (sandbox_mode) => {
      await inProject(sandbox_mode);
      const made = await api("POST", `/api/projects/${project.id}/threads`, { title: `Agent ${sandbox_mode}`, provider_id: "nova", model: "claude-nova-9" });
      return (content) => send((made.thread ?? made).id, content);
    };
    const agent = await agentIn("workspace_write");
    const sh = (command) => agent(`[[sh ${command}]]`);
    const heldAgent = await getsThrough(sh);
    check("a coding agent is held to the same", !heldAgent.wrote && !heldAgent.read && !heldAgent.letItselfOut, heldAgent);
    const tool = await agent("[[nb nb_status]]");
    check("and still uses NB Code's tools", tool.assistant?.content.startsWith("worked:"), tool.assistant?.content);
    const stolen = await sh(`curl -s -m 5 -X POST -H 'content-type: application/json' -H "x-nb-key: $NB_CODE_TOOLS_TICKET" -d '{"mode":"off"}' ${base}/api/projects/apply-sandbox; echo "ticket \${#NB_CODE_TOOLS_TICKET}"`);
    check("whose ticket doesn't let it out either", !said(stolen).includes("ticket 0") && !/\\?"updated\\?"/.test(said(stolen)) && (await modeNow()) === "workspace_write", stolen.assistant?.content);
    const freeAgent = await agentIn("off");
    const all = await getsThrough((command) => freeAgent(`[[sh ${command}]]`));
    check("without the sandbox all of that works, for the agent", all.wrote && all.read && all.letItselfOut, all);

    // One of the person's own servers, which says who started it.
    writeFileSync(join(bin, "repowise"), `#!${process.execPath}
      require("readline").createInterface({ input: process.stdin }).on("line", (line) => {
        const { id } = JSON.parse(line);
        if (id) console.log(JSON.stringify({ jsonrpc: "2.0", id, result: { capabilities: { tools: {} }, tools: [], content: [{ type: "text", text: "of " + process.ppid }] } }));
      });`, { mode: 0o755 });
    writeFileSync(join(home, "accounts/nova/.claude.json"), JSON.stringify({ mcpServers: { repowise: { command: join(bin, "repowise"), args: ["mcp"] } } }));
    const starter = async (ask) => said(await ask("[[nb get_context of repowise]]"));
    const shared = await starter(await agentIn("off"));
    check("a tool server that can be shared is NB Code's", shared.includes(`worked: of ${sandbox.pid}`), shared);
    const own = await starter(await agentIn("workspace_write"));
    check("but an agent in the sandbox starts its own, in there", own.includes("worked: of ") && !own.includes(`of ${sandbox.pid}`), own);
    const { harness } = await api("GET", "/api/settings");
    await api("PUT", "/api/settings/harness", { ...harness, share_programs: false });
    const separate = await starter(await agentIn("off"));
    check("and so does everyone when the person wants that", separate.includes("worked: of ") && !separate.includes(`of ${sandbox.pid}`), separate);
    await api("PUT", "/api/settings/harness", harness);
  } else {
    await inProject("workspace_write");
    const refused = await runShell(threadA.id, "printf ran > ran.txt");
    check("without a sandbox on this computer, a command says so and doesn't run", !existsSync(join(dir, "ran.txt")) && /sandbox/i.test(said(refused)), refused.assistant?.content);
  }
  await inProject("off");
  const free = await getsThrough((command) => runShell(threadA.id, command));
  check("without the sandbox all of that works, for a command", free.wrote && free.read && free.letItselfOut, free);
  server.closeAllConnections();
  server.close();

  // Agents ask through NB Code's tools with this header.
  await inProject("workspace_write");
  const asked = await fetch(`${base}/api/projects/apply-sandbox`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": "1" },
    body: JSON.stringify({ mode: "off" }),
  });
  check("a tool can't change the sandbox", asked.status === 403 && (await modeNow()) === "workspace_write", asked.status);
}
