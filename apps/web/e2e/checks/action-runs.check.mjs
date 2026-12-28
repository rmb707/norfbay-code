// A run of a project's action when the page, the connection or NB Code itself goes away: it's never done twice, and one that
// was cut off says so.
import { existsSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { connect, poll } from "../helpers.mjs";
import { daemon } from "../sandbox.mjs";

export const options = { projects: 1, threads: 1, messages: 0 };

export default async function ({ sandbox, check }) {
  const { project, dir, threads } = sandbox.projects[0];
  const file = (name) => join(dir, name);
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const deploys = () => (existsSync(file("ran.txt")) ? readFileSync(file("ran.txt"), "utf8").split("\n").length - 1 : 0);
  const steps = "echo x >> ran.txt; echo uploaded 3 of 7; while [ ! -e go ]; do echo . >> beat.txt; sleep 0.1; done; echo uploaded 7 of 7";
  writeFileSync(file("nb.json"), JSON.stringify({ actions: { deploy: steps } }));

  const actions = `/api/projects/${project.id}/actions`;
  const { digest } = (await sandbox.api("GET", actions)).actions[0];
  const start = async (more) => (await sandbox.api("POST", `${actions}/run`, { action: "deploy", ...more })).run;
  /** A run is there before its first command has done anything. */
  const deployed = (times) => poll(() => deploys() >= times, 20_000);
  const read = async (name) => (await sandbox.api("GET", `/api/action-runs/${name}`)).run;
  const goesOn = async () => {
    const before = statSync(file("beat.txt")).size;
    await sleep(600);
    return statSync(file("beat.txt")).size > before;
  };

  const asked = { digest, instead_of: "" };
  const first = await start(asked);
  // The same request again, and a phone that doesn't know that it runs.
  const more = await Promise.all([start(asked), start({}), start(asked), start({})]);
  await deployed(1);
  check("five requests start one run", more.every((run) => run.execution === first.execution) && deploys() === 1, `${deploys()} deploys`);
  // A crash loses what was printed in the last seconds.
  await sleep(6000);

  /** `request` is the one that started `run`. */
  const cutOff = async (how, signal, run, request) => {
    const count = deploys();
    check(`before ${how} it goes on`, await goesOn());
    await sandbox.restart(signal);
    const back = await read(run.execution);
    check(`after ${how} the same run says that it was interrupted`, back.interrupted && back.status === "stopped");
    check("with what it printed until then", back.output === "uploaded 3 of 7", back.output);
    check("and nothing of it goes on", !(await goesOn()));
    const late = await start(request);
    check("the request that started it does nothing when it arrives again", late.execution === run.execution && late.interrupted && deploys() === count, `${deploys()} deploys`);
  };
  await cutOff("a crash", "SIGKILL", first, asked);
  const next = { instead_of: first.execution };
  const second = await start(next);
  await deployed(2);
  await cutOff("a normal quit", "SIGTERM", second, next);

  // An agent that goes on after the restart, through the program that agents get.
  const mcp = connect(daemon(), ["mcp-stdio"], { NB_CODE_URL: sandbox.base, NB_CODE_HOME: sandbox.home, HOME: sandbox.home, NB_CODE_THREAD_ID: threads[0].id });
  try {
    const deploy = (wait_secs) => mcp.call("nb_action_run", { project_id: project.id, action: "deploy", wait_secs });
    const told = await deploy(5);
    check("an agent first hears that it was interrupted", told.data?.status === "interrupted" && told.data.note.includes("how far it came") && deploys() === 2, told.text);
    const begun = await deploy(0);
    await deployed(3);
    check("and can then start it", begun.data?.status === "running" && !begun.data.note && deploys() === 3, begun.text);
    // The second of these sees it still running a second later, and by then the first has arrived as well. Only now may it end:
    // whoever asks after the end starts a new one.
    const waiting = deploy(30), still = await deploy(1);
    check("asking again while it runs starts nothing", still.data?.status === "running" && still.data.execution === begun.data.execution && deploys() === 3, still.text);
    writeFileSync(file("go"), "");
    const done = await waiting;
    check("asking again waits for that run", done.data?.status === "ok" && done.data.execution === begun.data.execution && done.data.output.endsWith("uploaded 7 of 7") && deploys() === 3, done.text);
    const kept = await read(begun.data.execution);
    check("which keeps how it ended", kept.status === "ok" && kept.exit_code === 0 && kept.output.includes("uploaded 7 of 7"), kept.status);
    await sandbox.restart("SIGKILL");
    const same = await read(begun.data.execution);
    check("also after a crash later on", same.status === "ok" && !same.interrupted && same.output === kept.output && deploys() === 3, same.status);
    const older = await read(first.execution).catch((error) => String(error));
    check("a run that another replaced is gone, not mistaken for it", typeof older === "string" && older.includes("404"), older);
  } finally {
    mcp.close();
  }
}
