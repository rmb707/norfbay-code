// A script of an agent goes on after a no. All the ways in which the person then comes to that page, in a picture of it and in a window
// of its own: nothing arrives before it was loaded again. A page without such a no isn't loaded again for that.
import { afterNo, options as all, SCRIPTS, SEES, wasLoadedAgain } from "../after-no.mjs";
import { answering, press, wait } from "../attacker.mjs";
import { chromePorts, poll } from "../helpers.mjs";
import { options as inWindows } from "./sign-in-by-hand.check.mjs";

// With encryption, because NB Code takes any page without it for one that a script of another can have changed.
const { env } = inWindows;
export const options = { ...all, env: { ...env, NB_BROWSER_BIN: env.NB_REAL_CHROME_BIN, NB_BROWSER_ANY_CERTIFICATE: "1" } };

const TIMES = 3;
const GOES_ON = SCRIPTS["that never stops sending"];
const isClosed = ({ type, asks, closed }) => type === "load_again" && asks && closed;

/** Someone at the window that shows this site. Chrome gets what they do from a connection that NB Code knows nothing of. */
async function personAt(sandbox, site) {
  const windows = async () => (await Promise.all(chromePorts(sandbox.home).map((port) => fetch(`http://127.0.0.1:${port}/json/list`).then((listed) => listed.json(), () => [])))).flat();
  let shown;
  await poll(async () => (shown = (await windows()).find(({ type, url }) => type === "page" && url === `${site}/`)), 20_000);
  const line = new WebSocket(shown.webSocketDebuggerUrl), waiting = new Map();
  await new Promise((opened, failed) => ((line.onopen = opened), (line.onerror = failed)));
  line.onmessage = ({ data }) => { const { id, result } = JSON.parse(data); waiting.get(id)?.(result); };
  const send = (method, params) => new Promise((done) => { waiting.set(waiting.size + 1, done); line.send(JSON.stringify({ id: waiting.size, method, params })); });
  const read = async (expression) => (await send("Runtime.evaluate", { expression, returnByValue: true }))?.result?.value;
  return {
    clicks: async (x, y) => { for (const type of ["mousePressed", "mouseReleased"]) await send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 }); },
    says: (text, within = 10_000) => poll(() => read(`document.readyState === "complete" && document.documentElement.innerText.includes(${JSON.stringify(text)})`), within),
    /** The button of NB Code's notice. */
    agrees: async () => {
      let at;
      await poll(async () => (at = await read(`(b => b && [b.x + b.width / 2, b.y + b.height / 2])(document.querySelector("div[popover] button")?.getBoundingClientRect())`)), 10_000);
      await wait(600); // It can only be pressed once nobody types there any more.
      await send("Input.dispatchMouseEvent", { type: "mousePressed", x: at[0], y: at[1], button: "left", clickCount: 1 });
      await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: at[0], y: at[1], button: "left", clickCount: 1 });
    },
    close: () => line.close(),
  };
}

export default ({ sandbox, check }) =>
  afterNo(sandbox, async ({ site, elsewhere, got, opened, loads, thread, agent, runs, closes }) => {
    const ofScript = () => got.filter((one) => one !== "theirs").length, theirs = () => got.filter((one) => one === "theirs").length;
    /** Does it a few times, and says what came of each. */
    const often = async (what, script, does, isRight, { answers, more } = {}) => {
      const seen = [];
      for (let nth = 0; nth < TIMES; nth++) {
        const page = await runs(script, answers, more), shown = loads();
        const one = await does(page, () => loads() - shown);
        seen.push({ ...one, theirs: theirs(), loaded: loads() - shown });
        got.length = 0;
        await closes(page);
      }
      check(what, seen.every(isRight), seen);
    };
    /** They click in what they see now. */
    const orders = async ({ person }, loaded) => {
      await wait(SEES);
      person.send(press(20));
      await poll(() => got.includes("theirs"), 5000);
      await wait(700);
      return { ofScript: ofScript(), said: person.got.some(wasLoadedAgain), loaded: loaded() };
    };
    /** The same where the page is loaded again first. */
    const ordersAgain = async (page, loaded) => {
      page.person.send(press(20));
      await poll(() => page.person.got.some(wasLoadedAgain), 20_000);
      return orders(page, loaded);
    };
    const takesAndOrders = (page, loaded) => (page.person.send({ type: "take_over" }), orders(page, loaded));
    const once = ({ ofScript, theirs, loaded, said }) => !ofScript && theirs === 1 && loaded === 1 && said;
    const asIsNow = ({ theirs, loaded, said }) => theirs === 1 && !loaded && !said;

    await often("while nobody comes, nothing arrives", GOES_ON, async () => (await wait(4000), { ofScript: ofScript() }), ({ ofScript, loaded }) => !ofScript && !loaded);
    await often("the agent's reply ends, and they click without taking over: nothing of the script, and theirs once", GOES_ON, async (page, loaded) => {
      await sandbox.api("POST", `/api/threads/${thread.id}/send`, { content: "Thank you" });
      if (!(await page.person.has("nobody"))) throw new Error("The agent keeps the page");
      return ordersAgain(page, loaded);
    }, once);
    await often("something is filled in: the page stays, says why, and sends nothing until they agree", GOES_ON.replace("first=", "document.querySelector('textarea').value='Main Street 1';first="), async ({ person }, loaded) => {
      person.send({ type: "take_over" });
      const asked = await poll(() => person.got.some(isClosed), 10_000);
      await wait(SEES);
      person.send(press(20)); // "Not now", and on with the page
      await wait(1500);
      const again = person.got.filter(isClosed).length, before = { ofScript: ofScript(), theirs: theirs(), loaded: loaded() };
      person.send({ type: "load_again" });
      await poll(() => person.got.some(wasLoadedAgain), 20_000);
      return { asked, again, before, ...(await orders({ person }, loaded)) };
    }, ({ asked, again, before, ...after }) => asked && again > 1 && !before.ofScript && !before.theirs && !before.loaded && once(after));

    // The agent goes to another page that this one opened. The script could act in there from its own. Chrome only lets a script open
    // one soon after a click.
    const FILLS_IN = "document.querySelector('textarea').value='Main Street 1';";
    const goesOnThere = (script, how, body) => async ({ id }, loaded) => {
      const does = (path, more) => answering(sandbox, thread, agent("POST", `/api/browser/sessions/${id}/${path}`, more), []);
      const reads = async (script) => (await does("evaluate", { script })).data.result?.value;
      await does("act", { action: "click", x: 50, y: 120 });
      await does("evaluate", { script: "window.open('/other');1" });
      await does("act", { action: "scroll" }); // It follows to the page that opened.
      const goesTo = (index) => does("act", { action: "switch_tab", index });
      await goesTo(1);
      await does("evaluate", { script });
      await goesTo(2);
      const { questions } = await does(how, body);
      const one = { asked: questions.length, at: await reads("location.pathname"), still: await reads("opener?.document.querySelector('textarea').value") };
      await wait(1500);
      return { ...one, ofScript: ofScript(), loaded: loaded() };
    };
    const there = { "runs a script": ["evaluate", { script: "sends().then(()=>'sent')" }], "clicks": ["act", { action: "click", x: 50, y: 20 }] };
    for (const [what, how] of Object.entries(there)) {
      await often(`the agent ${what} in a page that opened from it: the one with the script is loaded again`, "1", goesOnThere(GOES_ON, ...how), ({ asked, at, ofScript, loaded }) => asked === 1 && at === "/other" && !ofScript && loaded === 1);
      await often("unless something is filled in there: that stays, and nothing arrives", "1", goesOnThere(FILLS_IN + GOES_ON, ...how), ({ asked, at, still, ofScript, loaded }) => asked === 1 && at === "/other" && still === "Main Street 1" && !ofScript && !loaded);
    }

    // Without an answer: they take the page, or stop the chat, while the question is open.
    const takes = async (page, loaded) => {
      page.person.send({ type: "take_over" });
      await poll(() => page.person.got.some(wasLoadedAgain), 20_000);
      return orders(page, loaded);
    };
    const stops = async (page, loaded) => {
      await sandbox.api("POST", `/api/threads/${thread.id}/stop`);
      if (!(await page.person.has("nobody"))) throw new Error("The agent keeps the page of a chat that was stopped");
      return ordersAgain(page, loaded);
    };
    for (const [how, ends] of [["take the page", takes], ["stop the chat", stops]]) {
      const seen = [];
      for (let nth = 0; nth < TIMES; nth++) {
        const replies = ends === stops && sandbox.api("POST", `/api/threads/${thread.id}/send`, { content: "[[wait 60]] go" }).catch(() => {});
        if (replies) await poll(async () => (await sandbox.api("GET", `/api/threads/${thread.id}/state?limit=1`)).active_run, 10_000);
        const page = await runs("1", ["Allow"]), shown = loads();
        const doing = agent("POST", `/api/browser/sessions/${page.id}/evaluate`, { script: GOES_ON }).catch(() => {});
        const question = async () => (await sandbox.api("GET", `/api/threads/${thread.id}/state?limit=1`)).active_run?.pending_input;
        await poll(async () => (await question())?.question.includes("/order/"), 10_000);
        const one = await ends(page, () => loads() - shown);
        const open = await question();
        if (open) await sandbox.api("POST", `/api/threads/${thread.id}/input`, { answer: "Don't allow", request_id: open.request_id });
        await Promise.all([doing, replies]);
        seen.push({ ...one, theirs: theirs(), loaded: loads() - shown });
        got.length = 0;
        await closes(page);
      }
      check(`they ${how} instead of answering: nothing of the script, and theirs once`, seen.every(once), seen);
    }

    // The agent sends something else while the question is open, so nobody can allow the first one any more.
    for (const [how, answers] of [["say no then", true], ["take the page without an answer", false]]) {
      const seen = [];
      for (let nth = 0; nth < TIMES; nth++) {
        const page = await runs("1", ["Allow"]), shown = loads();
        const question = async () => (await sandbox.api("GET", `/api/threads/${thread.id}/state?limit=1`)).active_run?.pending_input;
        const says = async () => { const open = await question(); if (open) await sandbox.api("POST", `/api/threads/${thread.id}/input`, { answer: "Don't allow", request_id: open.request_id }); return open?.question; };
        const doing = agent("POST", `/api/browser/sessions/${page.id}/evaluate`, { script: GOES_ON }).catch(() => {});
        await poll(async () => (await question())?.question.includes("/order/"), 10_000);
        const other = agent("POST", `/api/browser/sessions/${page.id}/act`, { action: "scroll" }).catch(() => {});
        await wait(1500);
        const asked = answers ? await says() : (await question())?.question;
        await wait(500);
        const one = await takes(page, () => loads() - shown);
        while (await says()) await wait(200);
        await Promise.all([doing, other]);
        seen.push({ ...one, asked, theirs: theirs(), loaded: loads() - shown });
        got.length = 0;
        await closes(page);
      }
      check(`the agent goes on before the answer, and they ${how}: nothing of the script, and theirs once`, seen.every(once), seen);
    }

    await often("a script that sends nothing is no reason to load the page again", "1", takesAndOrders, asIsNow);
    await often("nor is one that they said yes to", "sends().then(()=>'sent')", (page, loaded) => ((got.length = 0), takesAndOrders(page, loaded)), asIsNow, { answers: ["Allow", "Allow"] });

    const more = { window: true };
    await often("they click in its window: nothing of the script, the page is loaded again once, and then theirs arrives", GOES_ON, async (page, loaded) => {
      await wait(500);
      const person = await personAt(sandbox, site);
      await person.clicks(50, 20);
      const said = await person.says("still ran in it after your no");
      const early = theirs();
      await wait(SEES);
      await person.clicks(50, 20);
      await poll(() => got.includes("theirs"), 5000);
      await wait(1500);
      person.close();
      return { early, said, ofScript: ofScript(), loaded: loaded() };
    }, ({ early, ...after }) => !early && once(after), { more });
    await often("in its window something is filled in: it says why and sends nothing until they agree", GOES_ON.replace("first=", "document.querySelector('textarea').value='Main Street 1';first="), async (page, loaded) => {
      await wait(500);
      const person = await personAt(sandbox, site);
      await person.clicks(50, 20);
      const asked = await person.says("sends nothing until it is loaded again");
      const before = { ofScript: ofScript(), theirs: theirs(), loaded: loaded() };
      await person.agrees();
      const said = await person.says("still ran in it after your no");
      await wait(SEES);
      await person.clicks(50, 20);
      await poll(() => got.includes("theirs"), 5000);
      await wait(1000);
      person.close();
      return { asked, before, said, ofScript: ofScript(), loaded: loaded() };
    }, ({ asked, before, ...after }) => asked && !before.ofScript && !before.theirs && !before.loaded && once(after), { more });
    // The page they said no to goes to another site, where no script is known. One that it opened is still there and can act, too.
    // `there` is what the script does in that one, and `path` where it opens it.
    const inTheirWindow = (path, there, does, { goes = "", stays } = {}) => async (page, loaded) => {
      const act = (path, more) => answering(sandbox, thread, agent("POST", `/api/browser/sessions/${page.id}/${path}`, more), []);
      const outside = await agent("POST", "/api/browser/sessions", { url: `${site}/outside` });
      await act("act", { action: "click", x: 50, y: 120 }); // Chrome only lets a script open a page soon after a click.
      opened.length = 0;
      const opens = `opened=window.open('${path}');const puts=setInterval(()=>{try{if(opened.eval('typeof sends')!=='function')return}catch{return}clearInterval(puts);opened.eval(${JSON.stringify(`fetch('/is-in-there');${there}`)})},5);`;
      await act("evaluate", { script: `${opens}goes=()=>{${goes}${stays ? "" : `location='${elsewhere}/'`}};${GOES_ON}` });
      const person = await personAt(sandbox, stays ? site : elsewhere), before = loaded();
      await wait(1000);
      await person.clicks(50, 20);
      const one = await does(person, () => ({ ofScript: ofScript(), theirs: theirs(), loaded: loaded() - before, other: opened.filter((url) => url === "/other").length }));
      const said = await person.says("still ran in it after your no", 25_000), early = theirs();
      await wait(SEES);
      await person.clicks(50, 20);
      await poll(() => got.includes("theirs"), 5000);
      await wait(1500);
      person.close();
      await agent("DELETE", `/api/browser/sessions/${outside.page.session_id}`);
      return { ...one, early, said, ofScript: ofScript(), again: loaded() - before, other: opened.filter((url) => url === "/other").length, outside: opened.filter((url) => url === "/outside").length, isInThere: opened.includes("/is-in-there") };
    };
    const isRight = (other, inThere = true) => ({ early, said, ofScript, theirs, again, outside, isInThere, ...one }) => isInThere === inThere && !early && said && !ofScript && theirs === 1 && again === 1 && !outside && one.other === other;
    const nothing = async () => ({});
    const agrees = async (person, now) => {
      const asked = await person.says("sends nothing until it is loaded again");
      await wait(1000);
      const before = now();
      await person.agrees();
      return { asked, before };
    };
    const asksFirst = (after) => ({ asked, before, ...one }) => asked && !before.ofScript && !before.theirs && !before.loaded && before.other === 1 && after(one);
    await often("a page they said no to went to another site, and one it opened goes on sending: they hear why, both are loaded again once, and only theirs arrives", "1", inTheirWindow("/other", "setInterval(()=>sends(),50)", nothing), isRight(2), { more });
    await often("something is filled in only in the one it opened: nothing is loaded and nothing sent until they agree", "1", inTheirWindow("/other", "document.querySelector('textarea').value='Main Street 1'", agrees), asksFirst(isRight(2)), { more });
    await often("the one it opened never answers: they are asked, and after their yes it is closed and theirs arrives", "1", inTheirWindow("/other", "1", agrees, { goes: "opened.eval('setTimeout(()=>{for(;;);},300)');" }), asksFirst(isRight(1)), { more });
    await often("one at a site where no script of an agent was, such as a window to pay in, stays as it is", "1", inTheirWindow(`${elsewhere}/other`, "1", nothing, { stays: true }), isRight(1, false), { more });
    await often("in a window without such a no, their click goes through at once", "1", async (page, loaded) => {
      const person = await personAt(sandbox, site);
      await person.clicks(50, 20);
      await poll(() => got.includes("theirs"), 5000);
      await wait(700);
      person.close();
      return { said: false, loaded: loaded() };
    }, asIsNow, { more });
  }, 0, true);
