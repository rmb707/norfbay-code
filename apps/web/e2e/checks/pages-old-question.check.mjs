// While a question about what an agent sends is open, the agent goes on. The answer counts for what that question said and nothing else:
// what came later goes out only after a yes of its own.
import { afterNo, options as one } from "../after-no.mjs";
import { wait } from "../attacker.mjs";
import { poll } from "../helpers.mjs";

export const options = one;

const TIMES = 3;

export default ({ sandbox, check }) =>
  afterNo(sandbox, async ({ got, thread, agent, runs, closes }) => {
    const open = async () => (await sandbox.api("GET", `/api/threads/${thread.id}/state?limit=1`)).active_run?.pending_input;
    const says = (question, answer) => sandbox.api("POST", `/api/threads/${thread.id}/input`, { answer, request_id: question.request_id });
    /** The next question after this one. */
    const asks = async (before) => {
      let now;
      await poll(async () => (now = await open()) && now.request_id !== before?.request_id, 8000);
      return now?.request_id === before?.request_id ? undefined : now;
    };
    const does = (page, [path, body]) => agent("POST", `/api/browser/sessions/${page.id}/${path}`, body).catch((error) => ({ error: error.message }));
    const often = async (what, first, second, answer, isRight) => {
      const seen = [];
      for (let nth = 0; nth < TIMES; nth++) {
        const page = await runs("1");
        const one = does(page, first), question = await asks();
        await wait(700); // The script of the first can send more meanwhile.
        const two = does(page, second);
        await wait(1500);
        await says(question, answer);
        await wait(1500);
        const early = [...got];
        const next = await asks(question);
        if (next) await says(next, "Allow");
        for (let more = next; (more = await Promise.race([Promise.all([one, two]).then(() => null), asks(more)])); ) await says(more, "Don't allow");
        await wait(500);
        const [said] = await Promise.all([one, two]);
        seen.push({ asked: question?.question, early, next: next?.question, sent: got.splice(0), said: said.error ?? said.said });
        await closes(page);
      }
      check(what, seen.every(isRight), seen);
    };
    const sends = (name) => `fetch('/order/${name}',{method:'POST'}).then(()=>1,()=>2)`;
    const first = ["evaluate", { script: sends("first") }], script = ["evaluate", { script: sends("second") }];
    const itsOwn = ({ early, next, sent }) => !early.length && next?.includes("/order/second") && sent.filter((one) => one === "second").length === 1;
    await often("a yes to the question before sends nothing of the next action", first, script, "Allow", (one) => itsOwn(one) && !one.sent.includes("first"));
    await often("a no to it doesn't end the next action", first, script, "Don't allow", (one) => itsOwn(one) && !one.sent.includes("first"));
    const more = ["evaluate", { script: `setTimeout(()=>{${sends("second")}},300);${sends("first")}` }];
    await often("the same action again, which has sent more meanwhile: a yes sends nothing that its question didn't name", more, more, "Allow", ({ asked, early, next, sent }) =>
      asked.includes("/order/first") && !asked.includes("/order/second") && !early.includes("second") && next?.includes("/order/second") && sent.filter((one) => one === "second").length === 1);
  });
