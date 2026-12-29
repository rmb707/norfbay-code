// What the owner types into the pages themselves: no agent gets it, and nobody loses it.
import { fileURLToPath } from "node:url";
import { button, poll } from "../helpers.mjs";
import { SHEET } from "./sign-in.check.mjs";
import { form, onSites, options as sizes } from "./sign-in-safety.check.mjs";
import { ALL } from "./sign-in-typed.check.mjs";

const hidden = fileURLToPath(new URL("../hidden-chrome.sh", import.meta.url));
export const options = { ...sizes, env: { NB_BROWSER_HEADLESS: "0", DISPLAY: ":0", NB_REAL_CHROME_BIN: hidden } };

const PAGES = {
  "/stay": form('onsubmit="return false"'),
  // As a server does that sends the form again with everything in it.
  "/hides": form(`onsubmit="this.password.setAttribute('value', this.password.value); this.hidden = true; return false"`),
  // A form in a shop, which nothing but its password field tells from others.
  "/dialog": form('onsubmit="return false"').replaceAll("Sign in", "Shop").replace("Next", "Go"),
  "/written": `<!doctype html><title>Sign in</title><script>onload = () => { document.open(); document.write('<h1>Sign in</h1><input type="password">'); document.close(); };</script>`,
  "/checkout": `<!doctype html><title>Checkout</title><h1>Pay</h1><p>The security code is on the back of your card</p><input name="street"><input autocomplete="cc-csc" placeholder="Security code">`,
  "/settings": `<!doctype html><title>Settings</title><h1>Mail server</h1><form onsubmit="return false"><input name="smtp" type="password" value="kept by the site" autofocus><button>Save</button></form>`,
  "/twice-typed": form('onsubmit="return false"', '<input name="first" type="password"><input name="again" type="password">'),
  // The name first, and then the password in the same page.
  "/steps": `<!doctype html><title>Sign in</title><h1>Sign in</h1><input name="user" autofocus><button id="next">Next</button><script>
    next.onclick = () => { document.querySelector("input").outerHTML = '<input name="password" type="password">'; document.querySelector("input").focus(); };</script>`,
  "/sends": form('method="get" action="/home"'),
  "/forgot": `<!doctype html><title>Forgot</title><h1>Reset your password</h1><input name="password_reset_email" type="email">`,
  "/contact": `<!doctype html><title>Contact</title><h1>Contact</h1><label>Describe the problem (never include passwords) <textarea></textarea></label>`,
  "/interrupts": form(`onsubmit="return false" oninput="setTimeout(() => confirm('Are you still there?'), 1000)"`),
  "/confirms": form(`onsubmit="confirm('Stay signed in?'); return false"`),
};

export default onSites(PAGES, ({ sandbox, page, agent, site, check, press, act, run, look, asks, open, byHand, inPicture, clicks, placeOf, ownPage, passwordIn }) => ({
  async "what the owner types"() {
    const typed = "typed by hand 1";
    for (const [path, ends] of [["/stay", "Not now"], ["/hides", "Enter"]]) {
      const name = `hand${path.slice(1)}`, session = await open(site.at(name, path));
      const answer = agent.call("computer_sign_in", { session_id: session });
      await page.until(button("Not now", SHEET), 20_000);
      const enter = { type: "key", key: "Enter", code: "Enter", key_code: 13, modifiers: 0 };
      await byHand(session, ...clicks(await placeOf(session, (one) => one.input_type === "password")), { type: "text", text: typed }, ...(ends === "Enter" ? [{ ...enter, down: true, text: "\r" }, { ...enter, down: false }] : []));
      if (ends === "Not now") await press("Not now");
      else await placeOf(session, () => true); // as the browser panel looks again
      const done = await answer, all = await run(session, ALL).then((all) => (all.includes("<form") ? all : run(session, ALL)));
      check(`an agent can't read what the owner typed (${path})`, done.data?.result?.signed_in === (ends === "Enter") && all.includes("<form") && !(done.text + all).includes(typed), [done.text.slice(0, 300), all.slice(0, 600)]);
      if (ends !== "Not now") continue;
      const again = agent.call("computer_sign_in", { session_id: session });
      const asked = await poll(async () => (await asks()).length, 3000);
      if (asked) await press("Not now");
      check("an agent hears their no to that again, without asking", !asked && (await again).text.includes("said no to this a moment ago"), (await again).text.slice(0, 300));
    }
  },
  async "a script that waits for the owner"() {
    const session = await open(site.at("waits", "/stay"));
    const listens = "void addEventListener('input', ({ target }) => (localStorage.k = (localStorage.k ?? '') + target.value), true)";
    const field = await placeOf(session, (one) => one.input_type === "password");
    await run(session, listens);
    await byHand(session, ...clicks(field), { type: "text", text: "typed by hand 2" });
    await look(session);
    const clicked = await run(session, "'read ' + localStorage.k");
    check("a script of an agent can't read along while the owner types", clicked.includes("read undefined"), clicked);
    // On another page of that site, which no agent has, they type at once.
    const own = await ownPage(site.at("waits", "/stay"));
    const again = (notes) => notes.some(({ message }) => message?.includes("loaded again"));
    const problem = await inPicture(own, [{ type: "text", text: "typed by hand 3" }], again).catch(String);
    check("also when they type without taking the page over first", !problem, problem);
    await agent.call("computer_close", { session_id: own });
  },
  async "a form that a script hides"() {
    const listens = "void addEventListener('input', (e) => (localStorage.k = 'something'), true); const form = document.querySelector('form'), field = form.password;";
    const hides = {
      "from screen readers": "form.setAttribute('aria-hidden', 'true');",
      "in a closed component": "const box = document.createElement('div'); form.before(box); box.attachShadow({ mode: 'closed' }).append(form); form.addEventListener('input', () => (localStorage.k = 'something'));",
      "behind dots of its own": "field.type = 'text'; field.name = 'x'; field.addEventListener('input', () => ((localStorage.k = 'something'), (field.value = field.value.replace(/./g, '•'))));",
      "as a plain field": "field.type = 'text'; field.name = 'x'; field.style.webkitTextSecurity = 'disc';",
    };
    for (const [nth, [how, script]] of Object.entries(hides).entries()) {
      const session = await open(site.at(`hides${nth}`, "/dialog"));
      const field = await placeOf(session, (one) => one.input_type === "password");
      await run(session, `(() => { ${listens} ${script} })()`);
      await byHand(session, ...clicks(field), { type: "text", text: "typed by hand 6" });
      await look(session);
      const read = await run(session, "'read ' + localStorage.k");
      check(`a script can't read along by hiding the form ${how}`, read.includes("read undefined"), read);
    }
  },
  async "paying"() {
    const session = await open(site.at("pays", "/checkout"));
    const [street, code] = [await placeOf(session, (one) => one.index === 1), await placeOf(session, (one) => one.index === 2)];
    await byHand(session, ...clicks(street), { type: "text", text: "Main Street 1" });
    await look(session);
    await run(session, "1");
    await byHand(session, ...clicks(code), { type: "text", text: "123" });
    const { result } = await sandbox.api("POST", `/api/browser/sessions/${session}/evaluate`, { script: "[...document.querySelectorAll('input')].map((field) => field.value).join()" });
    check("a checkout is not loaded again under its owner's hands", result.value === "Main Street 1,123", result.value);
  },
  async "keys during the reload"() {
    await run(await open(site.at("steps", "/steps")), "1");
    const own = await ownPage(site.at("steps", "/steps"));
    const next = await placeOf(own, ({ text }) => text === "Next");
    const keys = [..."hunter"].flatMap((key) => [true, false].map((down) => ({ type: "key", down, key, code: `Key${key.toUpperCase()}`, key_code: key.toUpperCase().charCodeAt(0), modifiers: 0, ...(down && { text: key }) })));
    const loaded = (notes) => notes.some(({ message }) => message?.includes("loaded again"));
    await inPicture(own, [...clicks(next), keys, ...keys], loaded);
    const seen = await look(own);
    check("keys that arrive while the page is loaded again don't land in another field", seen.data?.elements[0].tag === "input" && !seen.data.elements[0].value, seen.data?.elements ?? seen.text);
    await agent.call("computer_close", { session_id: own });
  },
  async "typing without taking over"() {
    const own = await ownPage(site.at("alone", "/stay"));
    const field = await placeOf(own, (one) => one.input_type === "password");
    await inPicture(own, [...clicks(field), { type: "text", text: "half" }], () => true);
    await new Promise((later) => setTimeout(later, 3500));
    const seen = await look(own), left = await passwordIn(own);
    check("an agent that looks later doesn't take it away either", seen.failed && seen.text.includes("is typing a password here") && left === "half", [seen.text.slice(0, 300), left]);
    let refused;
    const pause = () => new Promise((later) => setTimeout(later, 3500));
    const goesOn = await ownPage(site.at("goes-on", "/stay"));
    const clicksToo = async () => (refused = await act(goesOn, "click_xy", { x: 5, y: 5 }));
    await inPicture(goesOn, [...clicks(field), { type: "text", text: "half" }, pause, clicksToo, { type: "text", text: "more" }], () => true);
    const all = await passwordIn(goesOn);
    check("nor does one that wants to act, so the next keys arrive too", refused.text.includes("is typing a password here") && all === "halfmore", [refused.text.slice(0, 300), all]);
    const beside = await act(await ownPage(site.at("beside", "/stay")), "click_xy", { x: 5, y: 5 });
    const still = await passwordIn(goesOn);
    check("nor one that acts in another page of the account", beside.text.includes("using another page of this account") && still === "halfmore", [beside.text.slice(0, 300), still]);

    const asked = await ownPage(site.at("interrupts", "/interrupts"));
    let kinds;
    const answers = async (notes) => (refused = await act(asked, "click_xy", { x: 5, y: 5, accept_dialog: true }), (kinds = notes.map(({ type }) => type).filter((type) => ["question", "answered"].includes(type))));
    await inPicture(asked, [...clicks(await placeOf(asked, (one) => one.input_type === "password")), { type: "text", text: "half" }, pause, answers], () => true);
    check("and it doesn't answer what the page asks them", refused.text.includes("is typing a password here") && kinds.at(-1) === "question", [refused.text.slice(0, 300), kinds]);
    for (const session_id of [own, goesOn, asked]) await agent.call("computer_close", { session_id });
  },
  async "what only looks like a password by hand"() {
    const own = await ownPage(site.at("forgot", "/forgot"));
    await inPicture(own, [...clicks(await placeOf(own, ({ tag }) => tag === "input")), { type: "text", text: "ada@example.com" }], () => true);
    await new Promise((later) => setTimeout(later, 3500));
    const seen = await look(own);
    check("an email address is no password, whatever its field is called", seen.data?.elements[0].value === "ada@example.com", seen.data?.elements ?? seen.text);
    await agent.call("computer_close", { session_id: own });

    const contact = await ownPage(site.at("contact", "/contact"));
    await inPicture(contact, [...clicks(await placeOf(contact, ({ tag }) => tag === "textarea")), { type: "text", text: "The page is slow" }], () => true);
    let problem;
    const isThere = async () => (problem = await look(contact)).data?.elements[0].value === "The page is slow";
    check("nor is a message, whatever the words beside it say", await poll(isThere), problem.data?.elements ?? problem.text);
    await agent.call("computer_close", { session_id: contact });

    const session = await open(site.at("by-script", "/stay"));
    await run(session, "document.querySelector('[type=password]').focus(); document.execCommand('insertText', false, 'typed by a script')");
    const after = await look(session), left = await passwordIn(session);
    check("nor is what an agent's script types", !after.failed && left === "typed by a script", [after.text.slice(0, 200), left]);
  },
  async "a page that writes itself anew"() {
    const session = await open(site.at("written", "/written"));
    await byHand(session, ...clicks(await placeOf(session, (one) => one.input_type === "password")), { type: "text", text: "typed by hand 8" });
    await look(session);
    const read = await run(session, "'read ' + document.querySelector('[type=password]')?.value");
    check("what the owner types is also noticed in a page that writes itself anew", read.includes("read ") && !read.includes("by hand 8"), read);
  },
  async "a question while the owner signs in"() {
    const session = await open(site.at("parallel", "/confirms"));
    const signsIn = agent.call("computer_sign_in", { session_id: session });
    await page.until(button("Not now", SHEET), 20_000);
    const [field, next] = [await placeOf(session, (one) => one.input_type === "password"), await placeOf(session, ({ text }) => text === "Next")];
    let refused, kinds;
    const answers = async () => (refused = await act(session, "click_xy", { x: 5, y: 5, accept_dialog: false }));
    await inPicture(session, [{ type: "take_over" }, ...clicks(field), { type: "text", text: "typed by hand 7" }, ...clicks(next), { type: "give_back" }, answers], (notes) => (kinds = notes.map(({ type }) => type).filter((type) => ["question", "answered"].includes(type))).includes("question"));
    check("another call of the agent doesn't answer the owner's question meanwhile", /is signing in|Your action was not done/.test(refused.text) && kinds.at(-1) === "question", [refused.text.slice(0, 200), kinds]);
    await press("Not now");
    await signsIn;
  },
  async "looking while the owner types"() {
    const session = await open(site.at("looks", "/stay"));
    const field = await placeOf(session, (one) => one.input_type === "password");
    const answers = [];
    let left;
    await byHand(session, ...clicks(field), { type: "text", text: "half" }, async () => {
      for (const more of [{}, { log: "network" }, { log: "console" }]) answers.push(await look(session, more));
      left = await passwordIn(session);
    });
    check("an agent that looks doesn't take away what the owner types", left === "half" && answers.every(({ failed, text }) => failed && text.includes("still has it")), [left, ...answers.map(({ text }) => text.slice(0, 160))]);
  },
  async "an address with what the owner typed"() {
    const session = await open(site.at("sends", "/sends"));
    const [field, next] = [await placeOf(session, (one) => one.input_type === "password"), await placeOf(session, ({ text }) => text === "Next")];
    await byHand(session, ...clicks(field), { type: "text", text: "typed-by-hand-5" }, ...clicks(next));
    const seen = [(await look(session)).text, (await look(session, { log: "network" })).text, await run(session, "location.href")];
    check("a form that puts what the owner typed into an address doesn't show it to an agent", seen[0].includes("Welcome back") && !seen.join().includes("by-hand-5"), seen);
  },
  async "a question of the page"() {
    const session = await open(site.at("confirms", "/confirms"));
    const field = await placeOf(session, (one) => one.input_type === "password");
    const typed = [...clicks(field), { type: "text", text: "typed by hand 4" }, ...clicks(await placeOf(session, ({ text }) => text === "Next"))];
    const before = [];
    const answers = async () => before.push(await run(session, "1"), await act(session, "click_xy", { x: 5, y: 5, accept_dialog: false }));
    await inPicture(session, [{ type: "take_over" }, ...typed, { type: "give_back" }, answers], (notes) => notes.some(({ type }) => type === "question"));
    const left = await passwordIn(session);
    // Which of the two it hears first depends on whether they have given the page back by then.
    const waits = ["Your action was not done", "The page shows a question and waits for the person"].some((why) => before[0].includes(why));
    check("an agent that answers a question of the page doesn't get what the owner typed", waits && before[1].text.includes("took the password") && left === "", [left, before]);
  },
  async "a window of its own"() {
    const inWindow = (path) => ownPage(site.at("window", path), { window: true });
    const byOwner = (session, action, more) => sandbox.api("POST", `/api/browser/sessions/${session}/act`, { action, ...more });
    const types = async (session, nth, text) => byOwner(session, "type_index", { index: (await placeOf(session, (one) => one.input_type === "password")).index + nth, text });
    const values = "'read ' + [...document.querySelectorAll('[type=password]')].map(({ value }) => value).join()";

    const settings = await inWindow("/settings");
    const seen = [await run(settings, values), (await look(settings)).text, await run(settings, values)];
    check("a password that the site filled in stays, and nobody has to wait for it", seen[2].includes("read kept by the site"), seen);

    const twice = await inWindow("/twice-typed");
    await types(twice, 0, "typed in a window 1");
    await byOwner(twice, "click_index", { index: 2 });
    const during = await look(twice);
    const { result: left } = await sandbox.api("POST", `/api/browser/sessions/${twice}/evaluate`, { script: values });
    check("an agent has to wait while the owner types a password twice", during.text.includes("is typing a password here") && left.value === "read typed in a window 1,", [during.text.slice(0, 200), left.value]);
    await byHand(twice);
    await look(twice);
    const after = await run(twice, values);
    check("and doesn't get it when they are done", after.includes("read ,"), after);
    await act(twice, "type_index", { index: 1, text: "typed by an agent" });
    const own = await run(twice, values);
    check("what it typed itself stays", own.includes("read typed by an agent,"), own);

    const words = await inWindow("/stay");
    await run(words, "document.querySelector('[type=password]').name");
    await types(words, 0, "password");
    const read = [await run(words, values)];
    await byHand(words);
    await look(words);
    read.push(await run(words, values));
    check("nor one that is a word of its own script", !read.join().includes("read password") && read[1].includes("read "), read);
    for (const session_id of [settings, twice, words]) await agent.call("computer_close", { session_id });
  },
}));
