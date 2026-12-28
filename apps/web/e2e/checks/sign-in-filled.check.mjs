// What is filled in when the owner takes a page over stays, and no agent saves a form without the password that was in it.
import { button, poll } from "../helpers.mjs";
import { form, onSites } from "./sign-in-safety.check.mjs";

export { options } from "./sign-in-by-hand.check.mjs";

const PAGES = {
  // A shop with a closed sign-in, which writes what is typed into the attributes too, as many frameworks do.
  "/cart": `<!doctype html><title>Cart</title><h1>Cart</h1><input name="street"><div id="account" style="visibility:hidden"><input name="password" type="password"></div>
    <button id="enter">My account</button><p id="has"></p><script>const [street, password] = document.querySelectorAll("input");
    const says = () => (street.setAttribute("value", street.value), (has.textContent = "Street: " + street.value + ", password: " + password.value.length));
    says(document.oninput = says); enter.onclick = () => (account.style.visibility = "");</script>`,
  "/half-stays": form('onsubmit="return false"'),
  // As a site does that signs in without a form that is sent.
  "/half-hides": form('oninput="setTimeout(() => (this.hidden = true), 500)"'),
  "/half-sends": form('onsubmit="return false"').replace("Next", "Save"),
  "/mail": `<!doctype html><title>Mail</title><h1>Mail server</h1><form><input name="smtp" type="password"><button>Save</button></form><script>
    const form = document.querySelector("form"); form.smtp.value = localStorage.smtp ?? "";
    form.onsubmit = () => { localStorage.smtp = form.smtp.value; location.reload(); return false; };</script>`,
  // The next step takes the place of the one before.
  "/steps": `<!doctype html><title>Checkout</title><h1>Address</h1><input name="street"><button>Continue</button><script>
    document.querySelector("button").onclick = () => { document.body.innerHTML = '<h1>Card</h1><input name="cvv" style="-webkit-text-security: disc">'; };</script>`,
  "/one": form(`onsubmit="document.body.innerHTML = '<h1>Notes</h1><input name=&quot;note&quot;>'; return false"`),
  "/drawn": `<!doctype html><title>Shop</title><h1>Shop</h1><input name="search"><p id="more"></p>`,
  "/turned": form('onsubmit="return false"', '<input name="street"><input name="password" type="password"><input name="again" type="password">'),
  "/pays": `<!doctype html><title>Checkout</title><h1>Pay</h1><input name="street"><p id="has"></p><div style="visibility:hidden"><input type="password"></div><script>
    for (const [name, host] of [["card", "bank"], ["login", "login.pays"]]) document.write(\`<iframe name="\${name}" src="\${location.origin.replace("pays", host)}/card"></iframe>\`);
    onmessage = ({ data, origin }) => (has.textContent += " " + new URL(origin).hostname + ": " + data);</script>`,
  "/card": `<!doctype html><title>Card</title><style>body { margin: 0 } input { width: 100%; height: 100vh }</style><input oninput="parent.postMessage(value, '*')">`,
  // It begins something long when its field is emptied.
  "/busy": `${form('onsubmit="return false"', '<input name="note"><input name="password" type="password">')}<script>
    document.querySelector("[type=password]").oninput = ({ target }) => { for (const end = Date.now() + 60_000; !target.value && Date.now() < end; ); };</script>`,
};

export default onSites(PAGES, ({ sandbox, page, agent, site, check, act, run, look, open, byHand, inPicture, clicks, placeOf, ownPage, passwordIn }) => {
  const evaluate = async (session, script) => (await sandbox.api("POST", `/api/browser/sessions/${session}/evaluate`, { script })).result.value;
  const place = async (session, name) =>
    JSON.parse(await evaluate(session, `(({ x, y, width: w, height: h }) => JSON.stringify({ x, y, w, h }))(document.querySelector("[name=${name}], #${name}").getBoundingClientRect())`));
  const shows = async (session) => (await sandbox.api("GET", `/api/browser/sessions/${session}/state`)).observation.page_text;
  const loaded = ({ message }) => message?.includes("loaded again"), asksTo = ({ type, asks }) => type === "load_again" && asks;
  /** An agent ran a script there and filled in an address. */
  const withAddress = async (name) => {
    const session = await open(site.at(name, `/${name}`));
    await run(session, "1");
    await act(session, "type_index", { index: (await placeOf(session, (one) => one.tag === "input")).index, text: "Main Street 1" });
    return session;
  };
  return {
    async "a page with something filled in"() {
      const holds = async (session) => (await shows(session)).match(/Street: .*/)?.[0];
      const session = await open(site.at("fills", "/cart"));
      const [street, password, enter] = [await place(session, "street"), await place(session, "password"), await place(session, "enter")];
      await look(session);
      await run(session, "1");
      await act(session, "type_index", { index: (await placeOf(session, (one) => one.tag === "input")).index, text: "Main Street 1" });
      const seen = {};
      const secret = { type: "text", text: "typed by hand 9" };
      await byHand(session, ...clicks(street), { type: "text", text: " London " }, ...clicks(enter), ...clicks(password), secret,
        async (notes) => Object.assign(seen, { asked: notes.filter(asksTo).length, loaded: notes.some(loaded), before: await holds(session) }),
        { type: "load_again" }, (notes) => poll(() => notes.some(loaded), 20_000), ...clicks(enter), ...clicks(password), secret, async () => (seen.after = await holds(session)));
      check("a page with something filled in isn't loaded again before its owner agrees", seen.asked > 1 && !seen.loaded && seen.before.includes("London") && seen.before.includes("Street") && seen.before.endsWith("password: 0"), seen);
      check("and takes their password after that", seen.after === "Street: , password: 15", seen);

      await look(session);
      const notes = [];
      const collects = (heard) => notes.push(...heard);
      await byHand(session, ...clicks(street), { type: "text", text: "Side Street 2" }, collects);
      await look(session);
      await byHand(session, ...clicks(enter), ...clicks(password), collects);
      const kept = await holds(session);
      check("an agent that only looked is no reason to load it again", !notes.some(loaded) && !notes.some(asksTo) && kept === "Street: Side Street 2, password: 0", [notes, kept]);
      await look(session);
      await act(session, "navigate", { url: site.at("fills", "/cart") });
      let again;
      await byHand(session, ...clicks(street), async (notes) => (again = await poll(() => notes.some(loaded), 20_000)));
      check("but the next page is one", again);

      const takesOver = async () => {
        await look(session);
        await run(session, "1");
        await act(session, "type_index", { index: (await placeOf(session, (one) => one.tag === "input")).index, text: "Main Street 1" });
        await page.until(`document.querySelector('[aria-label^="Show Cart"]') || ${button("Take over")}`, 20_000);
        await page.ev(`document.querySelector('[aria-label^="Show Cart"]')?.click()`);
        await page.until(button("Take over"), 20_000);
        await page.ev(`${button("Take over")}.click()`);
        return page.until(button("Load again"), 20_000);
      };
      const asked = await takesOver();
      await page.ev(`${button("Load again")}?.click()`);
      const gone = await poll(async () => (await holds(session)) === "Street: , password: 0", 20_000);
      check("the panel asks them with a button", asked && gone && !(await page.ev(`!!${button("Load again")}`)), [asked, await holds(session)]);
      await page.ev(`${button("Give back")}?.click()`);
      const askedAgain = await takesOver();
      await page.until(button("Give back"));
      await page.ev(`${button("Give back")}.click()`);
      check("and no longer when they give the page back", askedAgain && (await page.until(`!${button("Load again")}`)));
      await page.ev(`document.querySelector('[aria-label="Back to the list"], [aria-label="Back"]')?.click()`);
    },
    async "a form with several steps"() {
      const session = await withAddress("steps");
      await act(session, "click_index", { index: (await placeOf(session, ({ text }) => text === "Continue")).index });
      const heard = [];
      await byHand(session, ...clicks(await place(session, "cvv")), (notes) => heard.push(...notes));
      const text = await shows(session);
      check("what was filled in before the step that they see counts too", heard.some(asksTo) && !heard.some(loaded) && text.includes("Card"), [heard, text]);
    },
    async "a password field that a script made look like any other"() {
      const session = await withAddress("turned");
      await run(session, "(() => { document.forms[0].password.type = 'text'; })()");
      let asked;
      await byHand(session, ...clicks(await place(session, "password")), { type: "text", text: "typed by hand 12" }, (notes) => (asked = notes.some(asksTo) && !notes.some(loaded)));
      const held = await evaluate(session, "document.forms[0].password.value");
      check("nothing is typed there before its owner agrees", asked && held === "", [asked, held]);
    },
    async "a login that a script draws"() {
      const heard = {};
      for (const [name, field] of [["label", '<label>Password <input name="x"></label>'], ["beside", '<div>Password</div><input name="x">']]) {
        const session = await open(site.at(`drawn-${name}`, "/drawn"));
        await run(session, `(() => { more.innerHTML = ${JSON.stringify(field)}; })()`);
        await byHand(session, ...clicks(await place(session, "x")), { type: "text", text: "a" }, (notes) => (heard[name] = [notes.some(asksTo), notes.some(loaded)]));
        heard[name].push(await evaluate(session, "document.querySelector('[name=x]')?.value ?? 'gone'"));
      }
      for (const [what, how] of Object.entries(heard)) check(`a field that a script made up to ask for a password is gone before anyone types (${what})`, how.join() === "false,true,gone", how);
    },
    async "a page that goes on without its login"() {
      const session = await open(site.at("one", "/one"));
      await run(session, "1");
      const index = async (fits) => (await placeOf(session, fits)).index;
      await act(session, "type_index", { index: await index((one) => one.input_type === "password"), text: "typed by an agent" });
      await act(session, "click_index", { index: await index(({ tag }) => tag === "button") });
      await act(session, "type_index", { index: await index(({ tag }) => tag === "input"), text: "Dear Ad" });
      let notes;
      await byHand(session, ...clicks(await place(session, "note")), { type: "text", text: "a" }, (heard) => (notes = [...heard]));
      const typed = await evaluate(session, "document.querySelector('[name=note]')?.value");
      check("someone can still type where an agent signed in and filled something in", typed?.length === 8 && typed.includes("a") && !notes.some(loaded), [typed, notes]);
    },
    async "a frame of another site"() {
      const session = await withAddress("pays");
      let asked, typed, own;
      await byHand(session, ...clicks(await place(session, "card")), { type: "text", text: "4111" },
        async (notes) => ((typed = await poll(async () => (await shows(session)).includes("bank.localhost: 4111"))), (asked = notes.some(asksTo) && !notes.some(loaded))),
        ...clicks(await place(session, "login")), { type: "text", text: "4222" }, async () => (own = await shows(session)));
      check("they can fill in a frame of another site without loading the page again", asked && typed, [asked, typed]);
      check("but not one of this site, which a script of it can read", !own.includes("4222"), own);
    },
    async "a page that is busy"() {
      const session = await open(site.at("busy", "/busy"));
      const [note, field] = [await placeOf(session, (one) => one.tag === "input"), await placeOf(session, (one) => one.input_type === "password")];
      await byHand(session, ...clicks(note), { type: "text", text: "stays here" }, ...clicks(field), { type: "text", text: "typed by hand 11" });
      const first = await look(session), second = await look(session);
      const held = await evaluate(session, "[...document.querySelectorAll('input')].map(({ value }) => value).join('|')").catch(String);
      check("a page that doesn't answer stays open, and no agent gets it", first.failed && first.text.includes("busy") && held === "stays here|", [first.text.slice(0, 300), held]);
      check("until the password is gone, and then it hears so", !second.failed && second.text.includes("Don't save"), second.text.slice(0, 500));
    },
    async "a long pause"() {
      const own = Object.fromEntries(await Promise.all(["stays", "hides", "sends"].map(async (name) => [name, await ownPage(site.at(name, `/half-${name}`))])));
      const types = async (session) => inPicture(session, [...clicks(await placeOf(session, (one) => one.input_type === "password")), { type: "text", text: "half" }], () => true);
      for (const session of Object.values(own)) await types(session);
      await inPicture(own.sends, clicks(await placeOf(own.sends, ({ text }) => text === "Save")), () => true);
      await new Promise((later) => setTimeout(later, 31_000)); // longer than an agent waits otherwise
      const waits = await look(own.stays), left = await passwordIn(own.stays);
      check("half a password waits for the rest while its owner looks it up", waits.failed && waits.text.includes("is typing a password here") && left === "half", [waits.text.slice(0, 200), left]);
      const others = [await look(own.hides), await look(own.sends)];
      check("but nobody waits for one that is out of sight or was sent", others.every(({ failed }) => !failed), others.map(({ text }) => text.slice(0, 200)));
      for (const session_id of Object.values(own)) await agent.call("computer_close", { session_id });
    },
    async "a password that the owner saves"() {
      for (const name of ["looks", "acts"]) {
        const session = await open(site.at(`saves-${name}`, "/mail"));
        const [field, save] = [await placeOf(session, (one) => one.input_type === "password"), await placeOf(session, ({ text }) => text === "Save")];
        await byHand(session, ...clicks(field), { type: "text", text: "typed by hand 10" }, ...clicks(save));
        const told = await (name === "looks" ? look(session) : act(session, "click_xy", { x: save.x + save.w / 2, y: save.y + save.h / 2 }));
        if (name === "acts") await look(session);
        const saved = await run(session, "'saved ' + (localStorage.smtp === ['typed', 'by', 'hand', '10'].join(' '))");
        check(`an agent that ${name} hears that the password is gone from the form, before it saves that`, told.text.includes("Don't save") && !told.text.includes("by hand 10") && saved.includes("saved true"), [told.text.slice(0, 500), saved]);
      }
    },
  };
});
