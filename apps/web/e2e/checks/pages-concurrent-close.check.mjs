// Opening and closing guarded agent pages concurrently must never hang a navigation in the same Chrome
// (regression check for stacked browser-level Fetch.enable teardown), and the owner's own page must stay fast and unheld.
import { createServer } from "node:http";
import { options as besideOwner } from "./sign-in-by-hand.check.mjs";

export const options = {
  ...besideOwner,
  env: { ...besideOwner.env, NB_BROWSER_MAX_SESSIONS: "12" },
};

const TARGET_OPENS = Number(process.env.NB_CONCURRENT_OPENS ?? 300);
const WORKERS = 5;

export default async function ({ sandbox, check }) {
  const posts = [];
  const web = createServer((asked, answer) => {
    if (asked.method === "POST") posts.push(asked.url);
    answer
      .setHeader("content-type", "text/html")
      .end(`<!doctype html><title>Page</title><h1>Here</h1><script>setInterval(() => (document.title = Date.now()), 200)</script>`);
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, resolve));
  const agent = async (method, path, body) => {
    const answer = await fetch(`${sandbox.base}/api/browser/sessions${path}`, {
      method,
      headers: {
        "content-type": "application/json",
        "x-nb-key": sandbox.key,
        "x-nb-asker": sandbox.projects[0].threads[0].id,
      },
      body: body && JSON.stringify(body),
    });
    const said = await answer.json().catch(() => ({}));
    return answer.ok ? said : { error: said.error ?? answer.status };
  };
  try {
    // Open the owner's own window so agents share Chrome with the person.
    const own = (await sandbox.api("POST", "/api/browser/profiles/nb-default/window", { url: `http://own.localhost:${sandbox.port + 10}/own` })).session_id;
    const keeps = (await agent("POST", "", { url: `http://keeps.localhost:${sandbox.port + 10}/page` })).observation?.session_id;
    const bad = [], times = [];
    let opened = 0, nth = 0;
    const opens = async (name) => {
      const at = Date.now();
      const said = await agent("POST", "", { url: `http://${name}.localhost:${sandbox.port + 10}/page` });
      const took = Date.now() - at;
      times.push(took);
      opened++;
      if (said.error || took > 15_000) bad.push([opened, took, name, said.error ?? "slow"]);
      return said.observation?.session_id;
    };
    const closes = (id) => id && agent("DELETE", `/${id}`);
    const works = async (of) => {
      while (opened < TARGET_OPENS && !bad.length) {
        const name = `s${of}x${nth++ % 5}`, way = nth % 3;
        const first = await opens(name);
        if (opened >= TARGET_OPENS || bad.length) {
          await closes(first);
          break;
        }
        if (way === 0) {
          await closes(first);
          await closes(await opens(name));
        } else if (way === 1) {
          const second = await opens(name);
          await Promise.all([closes(first), closes(second)]);
        } else {
          const [, second] = await Promise.all([closes(first), opens(name)]);
          await closes(second);
        }
      }
    };
    // While agents hammer open/close, the owner's own page sends a POST and must pass unheld and fast.
    let ownerOk = true, ownerSlowest = 0;
    const ownerPings = (async () => {
      for (let i = 0; i < 6 && !bad.length; i++) {
        await new Promise((r) => setTimeout(r, 400));
        const at = Date.now();
        const res = await sandbox.api("POST", `/api/browser/sessions/${own}/evaluate`, {
          script: `fetch('/owner-post-${i}', { method: 'POST', body: 'ok' }).then((r) => r.status)`,
        });
        const took = Date.now() - at;
        ownerSlowest = Math.max(ownerSlowest, took);
        if (res.result?.value !== 200 || took > 10_000) ownerOk = false;
      }
    })();

    await Promise.all([...Array.from({ length: WORKERS }, (_, i) => works(i + 1)), ownerPings]);
    await closes(keeps);
    await sandbox.api("DELETE", `/api/browser/sessions/${own}`);
    times.sort((a, b) => a - b);
    check(
      `opened ${times.length} times concurrently beside owner window without a hang (p50 ${times[times.length >> 1]} ms, max ${times.at(-1)} ms)`,
      !bad.length && times.length >= TARGET_OPENS,
      bad,
    );
    check(
      `owner's own page stayed unheld and fast during agent churn (${posts.length} POSTs, max ${ownerSlowest} ms)`,
      ownerOk && posts.length >= 6,
      { ownerOk, posts: posts.length, ownerSlowest },
    );
  } finally {
    web.closeAllConnections();
    web.close();
  }
}
