// After a no, the person takes over the page, while an agent's script goes on in it. Nothing of that script arrives, neither what it had
// sent until then nor what it sends later. The page is loaded again, once, and then their click goes through.
import { afterNo, early, LATER, options, SCRIPTS, SEES, untilLoadedAgain } from "../after-no.mjs";
import { press, wait } from "../attacker.mjs";
import { poll } from "../helpers.mjs";

export { options };

export default ({ sandbox, check }) =>
  afterNo(sandbox, async ({ got, loads, runs, closes }) => {
    for (const [what, script] of Object.entries(SCRIPTS)) {
      const before = [], theirs = [], asked = [], later = [], loaded = [];
      for (const ms of LATER) {
        const page = await runs(script);
        asked.push(page.question);
        await wait(ms); // One of the scripts sends all the while.
        const takes = Date.now(), shown = loads();
        page.person.send({ type: "take_over" }, press(20));
        await untilLoadedAgain(page);
        await wait(SEES);
        page.person.send(press(20));
        await poll(() => got.includes("theirs"), 5000);
        await wait(500);
        const sent = got.splice(0);
        theirs.push(sent.filter((one) => one === "theirs").length);
        before.push(...early(sent, takes));
        later.push(sent.filter((one) => Number(one) >= takes).length);
        loaded.push(loads() - shown);
        await closes(page);
      }
      const all = (list, times) => list.every((one) => one === times);
      check(`[control] a script ${what} asks first`, asked.every((question) => question?.includes("/order/")), asked);
      check("what it had sent before the person takes over goes nowhere", !before.length, before);
      check("nor does what it sends later", all(later, 0), later);
      check("the page is loaded again once", all(loaded, 1), loaded);
      check("their own click goes through, once", all(theirs, 1), theirs);
    }
  });
