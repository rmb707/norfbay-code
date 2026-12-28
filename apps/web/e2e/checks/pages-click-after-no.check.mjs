// After a no, the page is loaded again for the person who takes it over. Whenever they then click, it arrives once, and nothing of the
// agent's script does. ROUNDS=20 measures it.
import { afterNo, options as one, SCRIPTS, untilLoadedAgain } from "../after-no.mjs";
import { press, wait } from "../attacker.mjs";
import { poll } from "../helpers.mjs";

const ROUNDS = Number(process.env.ROUNDS ?? 3);
const AFTER = [0, 100, 500, 1000, 2000];
const GOES_ON = [SCRIPTS["that never stops sending"], SCRIPTS["that sends 50 orders and then keeps the page busy"]];

export const options = { ...one, threads: AFTER.length };

export default ({ sandbox, check }) =>
  Promise.all(AFTER.map((ms, number) => afterNo(sandbox, async ({ got, loads, runs, closes }) => {
    const theirs = [], later = [], loaded = [], silent = [];
    for (let nth = 0; nth < ROUNDS; nth++) {
      const page = await runs(GOES_ON[nth % 2]), shown = loads();
      page.person.send({ type: "take_over" });
      silent.push(await untilLoadedAgain(page));
      await wait(ms);
      page.person.send(press(20));
      await poll(() => got.includes("theirs"), 3000);
      await wait(300);
      const sent = got.splice(0);
      theirs.push(sent.filter((one) => one === "theirs").length);
      later.push(sent.length - theirs.at(-1));
      loaded.push(loads() - shown);
      await closes(page);
    }
    const all = (list, times) => list.every((one) => one === times);
    check(`a click ${ms} ms after the page was loaded again arrives once`, all(theirs, 1), theirs);
    check("before that, they hear at each click why nothing happens", all(silent, 0), silent);
    check("nothing of the script does", all(later, 0), later);
    check("the page is loaded again once", all(loaded, 1), loaded);
  }, number)));
