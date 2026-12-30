// Real dispatcher and chat endpoint with two subscriptions using a sandbox CLI.
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0, opensPages: false };

export default async function ({ sandbox, check }) {
  const { api, model, person, projects } = sandbox;
  const path = "/api/loops/" + projects[0].project.id;
  const config = join(person, ".config", "nb-code");
  mkdirSync(config, { recursive: true });
  const configure = routes => writeFileSync(join(config, "loop-models.json"), JSON.stringify({ routes }));
  const first = { provider: "alpha", work: "worker", review: "reviewer" };
  const backup = { provider: "beta", work: "second", review: "second" };
  const bin = join(person, ".local/bin");
  mkdirSync(bin, { recursive: true });
  const log = join(person, "requests.log");
  const requests = () => existsSync(log) ? readFileSync(log,"utf8").trim().split("\n") : [];
  writeFileSync(join(bin, "claude"), `#!/bin/sh
case "$1" in auth|login) echo '{"loggedIn":true}'; exit;; --version) echo 9.9.9; exit;; esac
while [ "$#" -gt 0 ]; do
  if [ "$1" = --model ]; then echo "$2" >> '${log}'; break; fi
  shift
done
printf '%s\\n' '{"type":"assistant","session_id":"s","message":{"id":"m","role":"assistant","content":[{"type":"text","text":"Checked.\\nVERDICT: PASS"}]}}'
printf '%s\\n' '{"type":"result","session_id":"s","subtype":"success","is_error":false,"result":"Checked.\\nVERDICT: PASS"}'
`, {mode:0o755});
  for (const route of [first, backup]) {
    await api("POST", "/api/settings/providers", {
      id: route.provider, display_name: route.provider, provider_tier: "frontier", driver: "claude_cli",
      enabled: true,
      default_model: "other", allowed_models: ["other", route.work, route.review],
    });
  }
  const draft = { goal: "Read the test. [[say Receipt found.\nVERDICT: PASS]]",
    tasks: [{title: "Check the test"}], parallel: 1, budget: 3, interval_minutes: 0 };
  const {loop} = await api("POST", path, draft);
  const read = async id => (await api("GET",path)).loops.find(b=>b.id===id);
  const action = (id, action) => api("POST", path + "/" + id, {action, task:0});
  configure([first, backup]);
  await api("POST", "/api/threads/thr_" + loop.id + "/send", {content: "[[say Still paused.]] Check progress."});
  check("the conversation uses the coordinator without starting a worker", await poll(async () =>
    requests().length === 1 && !(await api("GET", "/api/threads/thr_" + loop.id + "/state")).active_run, 15000) &&
    requests()[0] === "reviewer" && (await read(loop.id)).used === 0, requests());
  await action(loop.id,"start");
  const done = await poll(async () => (await read(loop.id)).status === "completed", 25000);
  const result = await read(loop.id);
  check("scout and final review follow separate model choices", done && result.used===2 &&
    requests().join() === "reviewer,worker,reviewer", [result.tasks.map(t=>t.worker), requests()]);
  configure([{...first,work:"absent"}, backup]);
  const {loop: next} = await api("POST",path,draft);
  await action(next.id,"start");
  check("a missing work model falls through to the exact backup pair", await poll(async () =>
    (await read(next.id)).status==="completed",25000) && requests().slice(-2).join()==="second,reviewer",
    requests());
  configure([{provider:"mock",work:"mock-1",review:"mock-1"}]);
  const {loop: denied} = await api("POST",path,draft);
  const before = requests().length;
  await action(denied.id,"start");
  check("a local-only list cannot silently switch subscriptions or use a launch", await poll(async () =>
    (await read(denied.id)).status==="blocked",10000) && (await read(denied.id)).used===0 && requests().length===before && model.requests.length===0);
}
