// A yes that comes too late counts for the action that is done again then, and for nothing after it.
import { createServer } from "node:http";
import { answering, asking, at, chat, sites, wait } from "../attacker.mjs";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 0, env: { NB_BROWSER_HEADLESS: "1" } };

const LEAVES_AFTER = 1000;
/** Its button orders, and then the page goes on by itself while the person is still asked. */
const page = (name, top, next) => `<!doctype html><title>${name}</title><button ${at(top)} onclick="fetch('/order',{method:'POST'})${next ? `;setTimeout(()=>location='${next}',${LEAVES_AFTER})` : ""}">Continue</button>`;
const PAGES = { "/leaves": page("Leaves", 0, "/same"), "/same": page("Same", 0), "/moves": page("Moves", 0, "/lower"), "/lower": page("Lower", 100) };

export default async function ({ sandbox, check }) {
  const got = [];
  const web = createServer((asked, answer) => {
    if (asked.method === "POST") got.push(asked.url);
    answer.setHeader("set-cookie", "session=ada; HttpOnly").setHeader("content-type", "text/html").end(PAGES[asked.url] ?? "");
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, resolve));
  const [site] = sites(sandbox.port + 10), thread = sandbox.projects[0].threads[0];
  const agent = asking(sandbox, chat(thread));
  const act = ({ session_id }, how) => agent("POST", `/api/browser/sessions/${session_id}/act`, { action: "click", ...how });
  /** A page in which the agent may click. */
  const open = async (path) => {
    const { page } = await agent("POST", "/api/browser/sessions", { url: site + path });
    return (await answering(sandbox, thread, act(page, { x: 600, y: 500 }), ["Allow"])).page;
  };
  const late = () => wait(LEAVES_AFTER + 1000);
  try {
    await open("/same"); // The browser is signed in there from now on.
    const first = await open("/leaves");
    let done = await answering(sandbox, thread, act(first, { x: 50, y: 20 }), ["Allow"], async () => { check("nothing goes out while the person is asked", !got.length, got); await late(); });
    await poll(() => got.length);
    await wait(500);
    check("a late yes sends it once and asks nothing more", done.page?.title === "Same" && got.splice(0).join() === "/order" && done.questions.length === 1 && done.questions[0].includes("/order"), [done.error, done.page?.title, done.questions, got]);

    const button = (seen) => seen.elements.find(({ text }) => text === "Continue").index;
    for (const [what, how] of Object.entries({ "does nothing": () => ({ x: 50, y: 20 }), fails: (seen) => ({ index: button(seen) }) })) {
      const seen = await open("/moves");
      done = await answering(sandbox, thread, act(seen, how(seen)), ["Allow"], late);
      check(`[control] done again, it ${what}`, !!done.error === (what === "fails") && done.questions.length === 1 && !got.length, [done.error, done.questions, got]);
      done = await answering(sandbox, thread, act(seen, { x: 50, y: 120 }));
      await wait(500);
      check(`the same request later asks when the action that was allowed ${what}`, done.questions[0]?.includes("/order") && !got.length, [done.error, done.questions, got.splice(0)]);
    }
  } finally {
    web.closeAllConnections();
    web.close();
  }
}
