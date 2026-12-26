// The board agents share, with real helpers, chats and merges: nobody has to remember to keep it up to date.
import { execFileSync } from "node:child_process";
import { existsSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 2, threads: 4, messages: 2 };

export default async function ({ sandbox, chrome, check }) {
  const { project, dir, threads } = sandbox.projects[1];
  const root = `/api/projects/${project.id}`;
  for (const [key, value] of [["user.name", "Test"], ["user.email", "test@example.com"]]) execFileSync("git", ["-C", dir, "config", key, value]);
  const board = () => sandbox.api("GET", `${root}/swarm`);
  const lanes = async () => (await sandbox.api("GET", `${root}/state`)).lanes;
  const helper = async (title, prompt, role = "builder", wait = true) => {
    const { lane } = await sandbox.api("POST", `${root}/lanes`, { role, title, prompt, provider_id: "mock", model: "mock-1", parent_thread_id: threads[0].id });
    if (wait) await poll(async () => (await lanes()).find((l) => l.id === lane.id)?.status === "completed", 20_000);
    return (await lanes()).find((l) => l.id === lane.id);
  };
  const tool = (name, args) => `[[tool ${name} ${JSON.stringify(args)}]]`;
  const env = { HOME: sandbox.home, NB_CODE_HOME: sandbox.home, NB_CODE_INTERNAL_URL: sandbox.base };
  const chat = (thread) => connect(daemon(), ["mcp-stdio"], { ...env, NB_CODE_THREAD_ID: thread.id });

  const scout = await helper("Measure the header", tool("nb_swarm_note", { topic: "header", content: "The header gap is 8 px" }), "scout");
  const [note] = (await board()).notes;
  check("a helper on a local model saves a finding", note?.content === "The header gap is 8 px" && note.caller === scout.id && note.author === "Measure the header", note);

  await helper("Change the header gap", "Make it wider");
  const told = sandbox.model.requests.at(-1).messages.find((m) => m.role === "system").content;
  check("the next helper starts with it", told.includes("The header gap is 8 px") && told.includes("not checked by anyone else"), told.slice(-900));

  const builder = await helper("Add the gap file", tool("write_file", { path: "gap.txt", content: "8\n" }));
  check("a builder works in a folder of its own", builder.worktree_path && !existsSync(join(dir, "gap.txt")), builder.worktree_path);
  const merged = await sandbox.api("POST", `${root}/lanes/${builder.id}/merge`, {});
  const [landed] = (await board()).landed;
  check("merging it is recorded by itself", merged.ok && existsSync(join(dir, "gap.txt")) && landed?.summary === "Add the gap file" && landed.files.join() === "gap.txt" && landed.commit_sha, { merged, landed });
  check("without checks it doesn't count as checked", landed?.verified === false);

  const [one, two] = [chat(threads[1]), chat(threads[2])];
  try {
    const own = (await sandbox.api("POST", `/api/threads/${threads[1].id}/worktree/enable`, {})).thread.worktree_path;
    const claimed = await one.call("nb_swarm_claim", { scopes: [join(own, "src")], note: "Wider header" });
    check("a chat in a worktree reserves the project's folder", claimed.data?.claimed?.join() === "src", claimed.text);
    const refused = await two.call("nb_swarm_claim", { scopes: ["src/app.ts"] });
    check("another chat can't reserve a file in it", refused.failed && refused.text.includes(threads[1].id) && refused.text.includes("Wider header"), refused.text);
    const released = await one.call("nb_swarm_claim", { action: "release" });
    check("it frees all it has", released.data?.released?.join() === "src", released.text);
    writeFileSync(join(own, "wide.txt"), "16\n");
    await sandbox.api("POST", `/api/threads/${threads[1].id}/worktree/merge`, {});
    const latest = (await board()).landed[0];
    check("merging a chat is recorded too", latest.summary === threads[1].title && latest.files.join() === "wide.txt", latest);

    const slow = await helper("Hold a file", `${tool("nb_swarm_claim", { scopes: ["src/app.ts"] })} [[slow]]`, "builder", false);
    check("a helper reserves a file", await poll(async () => (await board()).assign.some((a) => a.caller === slow.id), 10_000));
    await sandbox.api("POST", `${root}/lanes/${slow.id}/cancel`, {});
    check("stopping the helper frees it", (await board()).assign.length === 0, (await board()).assign);

    const confirmed = await one.call("nb_swarm_review", { id: note.id, verdict: "confirmed", reason: "Measured it in src/app.ts", reviewer: "Header chat" });
    check("another agent confirms the finding", confirmed.data?.reviewed?.verdict === "confirmed", confirmed.text);
    const nobody = connect(daemon(), ["mcp-stdio"], env);
    const nameless = await nobody.call("nb_swarm_claim", { project_id: project.id, scopes: ["docs"] });
    nobody.close();
    check("an agent from outside has to say who it is", nameless.failed && nameless.text.includes("owner"), nameless.text);
    await two.call("nb_swarm_claim", { scopes: ["docs"], owner: "Docs chat" });
    await one.call("nb_swarm_claim", { action: "create_subtask", title: "Try it on a phone" });
    await one.call("nb_swarm_claim", { action: "next_subtask", assignee: "Header chat" });
  } finally {
    [one, two].forEach((agent) => agent.close());
  }

  const { thread } = await sandbox.api("POST", `${root}/master/enable`, {});
  for (const size of ["desktop", "phone"]) {
    const page = await chrome.page(sandbox.base, size);
    await page.goto(`/?project=${project.id}&thread=${thread.id}`);
    for (const name of [/^(Board|Focus)$/, /^(Swarm Blackboard|Shared by agents)$/]) {
      const tab = `[...document.querySelectorAll("button")].find((b) => ${name}.test(b.textContent.trim()))`;
      await page.until(tab, 10_000);
      await page.ev(`${tab}.click()`);
    }
    const section = (title) => `document.querySelector('section[aria-label="${title}"]')?.textContent`;
    check(`the board shows who confirmed it (${size})`, await page.until(`${section("Notes")}?.includes("Confirmed by Header chat: Measured it")`), await page.ev(section("Notes")));
    check(`and who has what (${size})`, await page.ev(`${section("Files in use")}.includes("Docs chat") && ${section("Tasks")}.includes("Header chat") && ${section("Finished work")}.includes("Add the gap file")`));
    if (process.env.E2E_SHOTS) await page.shot?.(join(process.env.E2E_SHOTS, `shared-board-${size}.png`));
    if (size === "phone") {
      await page.ev(`document.querySelector('[aria-label="Free docs for other agents"]').click()`);
      check("you can free it yourself", await page.until(`!${section("Files in use")}.includes("Docs chat")`), await page.ev(section("Files in use")));
    }
    check(`no page errors (${size})`, page.errors.length === 0, page.errors.join("; "));
  }
}
