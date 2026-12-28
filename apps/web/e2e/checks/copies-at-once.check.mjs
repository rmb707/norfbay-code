// Many helpers that change files start and end at the same time in the same projects, each with a copy of its own. One of the
// chats is in the sandbox, so Git runs there while the copies of others come and go around it.
import { asking, inSandbox, mayDo } from "../attacker.mjs";

export const options = { projects: 3, threads: 2, messages: 0 };

const ASKERS = 6, EACH = 12;

export default async function ({ sandbox, check }) {
  const person = asking(sandbox, {}, 170_000);
  await Promise.all([...sandbox.projects.map((it) => mayDo(sandbox, it, "full_bypass")), inSandbox(sandbox, sandbox.projects[1].threads[1])]);
  const refused = [];
  let slowest = 0;
  const ask = async (asker) => {
    const { project, threads } = sandbox.projects[asker % 2];
    const parent_thread_id = [undefined, ...threads][asker % 3]?.id;
    for (let task = 0; task < EACH; task++) {
      const began = Date.now();
      const { data, said } = await person("POST", `/api/projects/${project.id}/lanes`, { parent_thread_id, role: "builder", title: `Look ${asker} ${task}`, prompt: "Say hi. [[then Done.]]", provider_id: "mock", model: "mock-1" });
      slowest = Math.max(slowest, Date.now() - began);
      if (!data.lane) refused.push(said);
    }
  };
  await Promise.all(Array.from({ length: ASKERS }, (_, asker) => ask(asker)));
  check(`all ${ASKERS * EACH} helpers get a copy`, !refused.length, refused.length ? { refused: refused.length, first: refused.slice(0, 3) } : `the slowest after ${slowest} ms`);

  const { harness } = await sandbox.api("GET", "/api/settings");
  await sandbox.api("PUT", "/api/settings/harness", { ...harness, most_helpers: 4 });
  const long = (title) => person("POST", `/api/projects/${sandbox.projects[2].project.id}/lanes`, { role: "scout", title, prompt: "[[wait 9]]", provider_id: "mock", model: "mock-1" });
  const some = await Promise.all(["one", "two", "three", "four", "five", "six"].map(long));
  const over = some.filter(({ data }) => !data.lane).map(({ said }) => said);
  check("a number the person chose holds", over.length === 2 && over.every((said) => said.includes("4/4")), over);
}
