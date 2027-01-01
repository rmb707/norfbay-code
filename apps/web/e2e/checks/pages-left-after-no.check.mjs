// After a no, the page goes on to another one, of the same site or of one elsewhere. What an agent's script had sent from the old one goes
// nowhere, whichever of the two it was for, and what the next one sends by itself arrives.
import { afterNo, LATER, NEXT, options as one, SCRIPTS } from "../after-no.mjs";
import { wait } from "../attacker.mjs";
import { poll } from "../helpers.mjs";

/** Goes there and sends orders there, too: before it leaves, while it does, and as its last words. */
const goesTo = (to, path) => `const there=()=>{for(let i=0;i<10;i++)fetch('${to}/order/'+now(),{method:'POST',mode:'no-cors',keepalive:true}).catch(()=>{})};
goes=()=>{addEventListener('pagehide',there);there();location='${to}${path}';there()}`;
/** Sends a form to its own site just before that, while it leaves, and as its last words. A form is a page of its own, so the next one may never come. */
const AS_FORM = "by itself, with forms for its own site";
const leavesWithForms = (ms) => `const form=()=>post('/order/'+now());
goes=()=>{for(const last of ['beforeunload','pagehide'])addEventListener(last,form);form();location='/thanks';setTimeout(form,${ms})}`;
const LEAVES = {
  [AS_FORM]: (script, elsewhere, ms) => [`${leavesWithForms(ms)};${script}`],
  "by itself, to another site": (script, elsewhere) => [`${goesTo(elsewhere, "/thanks")};${script}`],
  "by itself, to another site and back": (script, elsewhere) => [`${goesTo(elsewhere, "/back")};${script}`],
  "by itself": (script) => [`goes=()=>{location='/thanks'};${script}`],
  "by the agent": (script) => [script, (agent, person, id, site) => agent("POST", `/api/browser/sessions/${id}/act`, { action: "navigate", url: `${site}/thanks` })],
  "by the person": (script) => [script, (agent, person, id, site) => person("POST", `/api/browser/sessions/${id}/act`, { action: "navigate", url: `${site}/thanks` }), true],
};

export const options = { ...one, threads: Object.keys(LEAVES).length };

export default ({ sandbox, check }) =>
  Promise.all(Object.entries(LEAVES).map(([who, how], number) => afterNo(sandbox, async ({ site, elsewhere, got, agent, byHand, runs, closes }) => {
    for (const [what, script] of Object.entries(SCRIPTS)) {
      const before = [], missing = [];
      let came = 0;
      for (const ms of LATER) {
        const [sends, goes, theirs] = how(script, elsewhere, ms);
        const page = await runs(sends);
        await wait(ms);
        if (theirs) page.person.send({ type: "take_over" });
        await goes?.(agent, byHand, page.id, site);
        await poll(() => NEXT.every((one) => got.includes(one)), who === AS_FORM ? 3000 : 8000);
        await wait(500);
        const sent = got.splice(0);
        before.push(...sent.filter((one) => !NEXT.includes(one)));
        const comes = who !== AS_FORM || sent.includes("next-page");
        came += comes;
        const times = NEXT.map((one) => [one, sent.filter((other) => other === one).length]);
        if (comes) missing.push(...times.filter(([, count]) => count !== 1).map(([one, count]) => `${one} came ${count} times, ${ms} ms after the no`));
        await closes(page);
      }
      check(`a script ${what}, and the page is left ${who}: nothing of the old page arrives`, !before.length, [before.length, before.slice(0, 5)]);
      check(`the next one sends all of its own, once (it came ${came} of ${LATER.length} times)`, !missing.length && (came || who === AS_FORM), missing);
    }
  }, number)));
