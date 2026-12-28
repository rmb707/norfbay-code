// The `nb` command the way a script uses it: what it prints, and how it ends.
import { execFile } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 1, threads: 1, messages: 0 };

export default async function ({ sandbox, check }) {
  const { base, home, root, port, api, projects: [{ dir, threads }] } = sandbox;
  const dead = `http://127.0.0.1:${port + 9}`;
  // `input: null` keeps the input open, as a program that never says it's done.
  const nb = (args, { cwd = dir, url = base, input = "", folder = home, as = {} } = {}) =>
    new Promise((resolve) => {
      const env = { ...process.env, HOME: home, NB_CODE_HOME: folder, NB_CODE_URL: url, ...as };
      const child = execFile(daemon(), ["cli", ...args], { cwd, env, timeout: 90_000 }, (error, out, err) => {
        const lines = () => out.trim().split("\n").filter(Boolean).map((line) => JSON.parse(line));
        resolve({ code: error?.code ?? 0, out, err, lines, last: () => lines().at(-1) });
      });
      // It may end without having read all of it.
      child.stdin.on("error", () => {});
      if (input !== null) child.stdin.end(input);
    });
  const model = ["--provider", "mock", "--model", "mock-1"];
  const run = (prompt, more = [], how) => nb(["run", ...model, ...more, prompt], how);
  const working = async () => (await nb(["threads", "--json"])).last().threads.filter((thread) => thread.is_running);

  const plain = await run("[[say All good]]");
  check("run prints the answer and ends with 0", plain.code === 0 && plain.out.trim() === "All good", plain);

  const piped = await run("-", ["--json"], { input: "[[say From the input]]" });
  check("it reads the prompt from the input", piped.code === 0 && piped.last().answer === "From the input", piped);
  check("JSON begins with the thread and ends with the answer", piped.lines()[0].type === "start" && piped.last().type === "done", piped.out);

  const began = Date.now();
  const endless = await run("-", ["--json", "--timeout", "2"], { input: null });
  check("an input that never ends counts for the time too", endless.code === 124 && endless.last().code === "timeout" && /input/.test(endless.last().message) && Date.now() - began < 20_000, endless);
  const huge = await run("-", ["--json"], { input: "many words ".repeat(200_000) });
  check("and one that is too long is refused", huge.code === 2 && /1 MB/.test(huge.last()?.message), huge);

  const wrote = await run('[[tool write_file {"path":"made.txt","content":"made\\n"}]] [[then Wrote it.]]', ["--json"]);
  check("what an agent changed is listed", wrote.code === 0 && wrote.last().changed_files?.includes("made.txt"), wrote);
  check("and its notes are not part of the answer", wrote.last().answer === "Wrote it.", wrote.last());

  const stat = await nb(["diff", "--stat"]);
  check("diff lists new files too", stat.code === 0 && stat.out.includes("made.txt"), stat);
  const patch = await nb(["diff"]);
  check("and shows the lines", patch.code === 0 && patch.out.includes("+made") && patch.out.includes("+export const added = 2;"), patch);

  mkdirSync(join(dir, "junk"));
  const asks = await run('[[tool run_shell {"command":"touch asked.txt && rm -r junk"}]]', ["--json"]);
  check("a command that needs a yes ends the run with 3", asks.code === 3 && asks.last().exit_code === 3 && asks.last().code === "needs_a_person", asks);
  check("without having run it", !existsSync(join(dir, "asked.txt")));
  check("and the question waits in the app", JSON.stringify(await api("GET", "/api/approvals")).includes("touch asked.txt"));

  const failed = await run("[[error 400]] no", ["--json"]);
  check("a turn that fails ends with 1", failed.code === 1 && failed.last().type === "error", failed);

  for (const reason of ["length", "content_filter", "refusal", "not_known_yet"]) {
    const early = await run(`[[finish ${reason}]] [[say As far as I got]]`, ["--json"]);
    check(`one that ends early (${reason}) ends with 3`, early.code === 3 && early.last().code === "not_finished" && early.last().exit_code === 3 && early.last().message.includes(reason), early);
  }
  const partly = await run("[[finish length]] [[say As far as I got]]");
  check("and prints what there is", partly.code === 3 && partly.out.startsWith("As far as I got") && /length/.test(partly.err), partly);

  // The agents' own programs say it in their own way. These play them.
  const bin = join(home, ".local/bin");
  mkdirSync(bin, { recursive: true });
  for (const [id, program, name] of [["nova", "claude", "claude-nova-9"], ["orbit", "codex", "gpt-nova-9"]]) {
    const file = join(bin, program), stand = join(import.meta.dirname, `../mock-${program}.mjs`);
    writeFileSync(file, `#!/bin/bash\nCODEX_STATE="${join(home, "codex.json")}" exec "${process.execPath}" "${stand}" "$@"\n`, { mode: 0o755 });
    await api("POST", "/api/settings/providers", { id, display_name: id, driver: `${program}_cli`, enabled: true, binary_path: file, default_model: name, allowed_models: [name] });
  }
  const by = (id, name, prompt) => nb(["run", "--json", "--provider", id, "--model", name, prompt]);
  for (const [who, id, name, reason] of [["Claude Code", "nova", "claude-nova-9", "refusal"], ["Codex", "orbit", "gpt-nova-9", "interrupted"]]) {
    const whole = await by(id, name, "[[limits]] Hello");
    check(`${who} that is done ends with 0`, whole.code === 0 && whole.last().type === "done" && whole.last().exit_code === 0, whole);
    const early = await by(id, name, `[[limits]] [[finish ${reason}]] Hello`);
    check(`${who} that stops early (${reason}) ends with 3`, early.code === 3 && early.last().code === "not_finished" && early.last().exit_code === 3 && early.last().message.includes(reason), early);
  }

  const slow = await run("[[wait 30]] later", ["--timeout", "3", "--json"]);
  check("one that takes too long ends with 124", slow.code === 124 && slow.last().code === "timeout", slow);
  check("and is stopped", (await working()).length === 0, await working());

  const unknown = await run("hi", ["--project", "no-such", "--json"]);
  check("an unknown project ends with 1", unknown.code === 1 && unknown.last().code === "project_not_found", unknown);
  const outside = await run("hi", ["--json"], { cwd: home });
  check("so does a folder that is in no project", outside.code === 1 && outside.last().code === "project_not_found", outside);
  const wrong = await nb(["run", "--bogus", "hi"]);
  check("a wrong option ends with 2", wrong.code === 2 && /--bogus/.test(wrong.err), wrong);
  const nobody = await run("hi", [], { url: dead });
  check("without NB Code it says so and ends with 1", nobody.code === 1 && /can't be reached/.test(nobody.err), nobody);

  const key = `sk-ant-api03-${"aB3x".repeat(24).slice(0, 95)}`;
  const secret = await run(`[[say The key is ${key} now]]`, ["--json"]);
  check("a key never reaches the output", secret.code === 0 && !secret.out.includes(key.slice(20, 60)), secret.out);

  const status = await nb(["status", "--json"]);
  check("status answers in JSON", status.code === 0 && typeof status.last() === "object", status);
  const doctor = await nb(["doctor", "--json"]);
  check("doctor ends by what it found", doctor.last().running === true && doctor.code === (doctor.last().ok ? 0 : 1), doctor);

  // The server wants its key from every program. A command that has none, or another one, gets nothing.
  const other = (name, key) => {
    const folder = join(root, name);
    mkdirSync(folder);
    copyFileSync(join(home, "settings.json"), join(folder, "settings.json"));
    if (key) writeFileSync(join(folder, "access-key.json"), JSON.stringify(key));
    return folder;
  };
  const wrongKey = "0".repeat(64);
  const [without, withWrong] = [other("no-key"), other("wrong-key", wrongKey)];
  const threadsBefore = (await nb(["threads", "--json"])).last().total;
  for (const [what, folder] of [["without a key", without], ["with a wrong key", withWrong]]) {
    const all = await Promise.all([["run", ...model, "--json", "hi"], ["diff", "--json"], ["status", "--json"], ["threads", "--json"], ["doctor", "--json"]].map((args) => nb(args, { folder })));
    check(`${what} every command is refused and says so`, all.every((one) => one.code === 1 && one.last().code === "key_refused" && one.last().message.includes("NB_CODE_HOME")), all);
  }
  check("and nothing was started", (await nb(["threads", "--json"])).last().total === threadsBefore);
  const seen = [];
  const elsewhere = createServer((req, res) => {
    seen.push([req.url, req.headers["x-nb-key"]]);
    res.writeHead(302, { location: "/elsewhere" }).end();
  });
  await new Promise((resolve) => elsewhere.listen(port + 8, "127.0.0.1", resolve));
  await nb(["status", "--json"], { url: `http://127.0.0.1:${port + 8}` });
  elsewhere.close();
  check("the key doesn't follow to another address", seen.length === 1 && seen[0][1] === sandbox.key, seen.map(([url]) => url));

  // Without the app, as in CI: the address of the running one leads nowhere.
  const left = () => readdirSync(tmpdir()).filter((name) => name.startsWith("nb-run"));
  const before = left();
  const own = await run("[[say Alone]]", ["--ephemeral"], { url: dead });
  check("--ephemeral works without the app", own.code === 0 && own.out.trim() === "Alone", own);
  const ownKey = await run("[[say Own key]]", ["--ephemeral"], { url: dead, folder: withWrong });
  check("with the key it makes itself, not the one of the app", ownKey.code === 0 && ownKey.out.trim() === "Own key", ownKey);
  check("which stays as it was", JSON.parse(readFileSync(join(withWrong, "access-key.json"), "utf8")) === wrongKey);
  const stuck = await run('[[tool run_shell {"command":"touch alone.txt && rm -r junk"}]]', ["--ephemeral", "--json"], { url: dead });
  check("there a question ends it, as nobody can answer", stuck.code === 3 && stuck.last().code === "needs_a_person" && !existsSync(join(dir, "alone.txt")), stuck);
  const free = await run('[[tool run_shell {"command":"touch alone.txt && rm -r junk"}]] [[then Done.]]', ["--ephemeral", "--unsupervised"], { url: dead });
  check("--unsupervised lets it run the command", free.code === 0 && existsSync(join(dir, "alone.txt")), free);
  mkdirSync(join(dir, "junk"));
  for (const variable of ["NB_CODE_THREAD_ID", "NB_CODE_STARTED_FOR", "NB_CODE_BY_AGENT"]) {
    for (const more of [[], ["--unsupervised"]]) {
      const agent = await run('[[tool run_shell {"command":"touch agent.txt && rm -r junk"}]]', ["--ephemeral", "--json", ...more], { as: { [variable]: threads[0].id } });
      check(`an agent can't start one of its own (${[variable, ...more].join(" ")})`, agent.code === 1 && agent.lines().length === 1 && agent.last().code === "not_for_agents" && !existsSync(join(dir, "agent.txt")), agent);
    }
  }
  check("nothing of its own stays behind", left().join() === before.join(), left());
}
