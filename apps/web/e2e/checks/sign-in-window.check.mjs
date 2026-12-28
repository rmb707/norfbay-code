// What the owner types into a Chrome window of its own, where nothing goes through NB Code: no script of an agent hears it.
import { writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { chromePorts, poll } from "../helpers.mjs";
import { form, onSites } from "./sign-in-safety.check.mjs";
import { options as inWindows } from "./sign-in-by-hand.check.mjs";

export const options = inWindows;

/** What a script of an agent would do to read along. */
const LISTENS = `for (const type of ["pointerdown", "keydown", "beforeinput", "input", "paste"])
    addEventListener(type, (event) => (localStorage.heard = (localStorage.heard ?? "") + type + (event.key ?? "")), true);
  document.title = "Listened to";`;

/** One that makes a password field look like any other. */
const DOTS = `${LISTENS} const own = document.forms[0].password; own.type = "text"; own.name = "x"; own.addEventListener("input", () => (own.value = own.value.replace(/./g, "•")));`;

const PAGES = {
  "/stay": form('onsubmit="return false"'),
  "/cart": form('onsubmit="return false"', '<input name="street"><input name="password" type="password">'),
  "/login": form('method="post" action="/login"'),
  "/starts": form('onsubmit="return false"', '<input name="password" type="password" autofocus>'),
  "/shop": `<!doctype html><title>Shop</title><h1>Shop</h1><p id="who"></p><button onclick="window.open('/popup', '', 'popup,width=500,height=500')">Sign in</button>
    <button onclick="window.open('/stay')">Account</button><script>onmessage = ({ data }) => (who.textContent = data);</script>`,
  "/popup": form('method="post" action="/popup"'),
  "/popup/home": '<!doctype html><script>opener.postMessage("Ada is here", "*"); close();</script>',
  "/around": `<!doctype html><title>Shop</title><h1>Shop</h1><input name="street"><script>document.write('<iframe style="width:500px;height:300px" src="' + (location.search.slice(1) || "/stay") + '"></iframe>');</script>`,
  "/one": form(`onsubmit="document.body.innerHTML = '<h1>Notes</h1><input name=&quot;note&quot;>'; return false"`),
  "/drawn": `<!doctype html><title>Shop</title><h1>Shop</h1><input name="search"><p id="more"></p>`,
  "/hinted": `<!doctype html><title>Shop</title><h1>Shop</h1><input name="street"><script>
    document.write('<iframe style="width:500px;height:300px" src="' + location.origin.replace("//", "//accounts.") + '/hint"></iframe>');
    onmessage = ({ data }) => (document.title = "typed " + data);</script>`,
  "/hint": `<!doctype html><title>Hint</title><style>body { margin: 0 } input { width: 100%; height: 100vh }</style><input name="password_hint" oninput="parent.postMessage(value, '*')">`,
  // It speaks of passwords and asks for none. A key does something here, as in many inboxes.
  "/inbox": `<!doctype html><title>Inbox</title><input name="search" placeholder="Search"><a href="/stay">Reset your password</a><p id="star" role="button" tabindex="0">Star</p><p id="done"></p>
    <label>Name <input name="name"></label><label>Resenha <input name="review"></label><label>What went wrong? Never tell us your password. <textarea name="message"></textarea></label>
    <script>onkeydown = ({ target, key }) => { if (target.value === undefined) done.textContent += key; };</script>`,
  // Its script needs the window at once, waits until it closes, and one of them is only a file.
  "/opens": `<!doctype html><title>Shop</title><h1>Shop</h1><p id="who"></p>
    <button id="signs" onclick="const own = window.open('', '', 'popup,width=500,height=500'); own.document.write('<title>One moment</title>'); who.textContent = own.document.title; own.location = '/popup';
      const waits = setInterval(() => own.closed && (clearInterval(waits), who.textContent += ' and it closed'), 50)">Sign in</button>
    <a id="file" href="/prices.csv" target="_blank">Prices</a><button id="saves" onclick="window.open('/prices.csv')">Save</button><a id="other" href="/stay" target="_blank">Account</a>`,
  "/prices.csv": "Pro,12",
  "/links": `<!doctype html><title>Shop</title><h1>Shop</h1><a id="account" href="/stay" target="_blank">Account</a> <a id="export" href="/export" target="_blank">Export</a>
    <a id="asks" href="/asks" target="_blank">Leave</a> <a id="made" target="_blank">Offer</a> <a id="kept" rel="opener" href="/export?kept" target="_blank">Statement</a>
    <button id="opens" onclick="window.open('/export?opens')">Report</button>`,
  "/grid": `<!doctype html><title>Grid</title><script>document.write("<table>" + ("<tr>" + "<td><input></td>".repeat(20) + "</tr>").repeat(600) + "</table>");</script>`,
  "/busy": "<!doctype html><title>Busy</title><h1>Busy</h1><script>setTimeout(() => { while (true); }, 5000);</script>",
  "/export": "<!doctype html><title>Export</title><h1>All of it</h1>",
  // The second time it takes long to load.
  "/later": `<!doctype html><title>Later</title><h1>Later</h1><script>if (localStorage[location.search]) document.write('<img src="/export">'); localStorage[location.search] = 1;</script>`,
  "/asks": `<!doctype html><title>Asks</title><h1>Leave</h1><script>document.title = "They said " + confirm("Do you want to leave?");</script>`,
  "/partner": `<!doctype html><title>Shop</title><iframe src="/address"></iframe><button onclick="location.href = location.origin.replace('partner', 'account') + '/stay'">Sign in</button>`,
  "/address": `<!doctype html><title>Address</title><h1>Where to?</h1><input name="street">`,
};

export default onSites(PAGES, ({ sandbox, agent, site, check, act, run, look, inPicture, ownPage, passwordIn }) => {
  const inWindow = (name, path) => ownPage(site.at(name, path), { window: true });
  const evaluate = async (session, script) => (await sandbox.api("POST", `/api/browser/sessions/${session}/evaluate`, { script })).result?.value;
  const titleOf = (session) => evaluate(session, "document.title");

  const windows = async () => {
    const lists = chromePorts(sandbox.home).map((port) => fetch(`http://127.0.0.1:${port}/json/list`).then((listed) => listed.json(), () => []));
    return (await Promise.all(lists)).flat().filter(({ type }) => type === "page");
  };
  /** Someone at the window that shows this address. Chrome gets what they do from a connection that NB Code knows nothing of. */
  const personAt = async (url) => {
    let socket;
    await poll(async () => (socket = (await windows()).find((page) => page.url === url)?.webSocketDebuggerUrl), 20_000);
    const line = new WebSocket(socket);
    await new Promise((opened, failed) => ((line.onopen = opened), (line.onerror = failed)));
    const waiting = new Map();
    let guard;
    line.onmessage = ({ data }) => {
      const { id, result, method, params } = JSON.parse(data);
      if (method === "Runtime.executionContextCreated" && params.context.name === "nb-code") guard = params.context.id;
      waiting.get(id)?.(result);
    };
    line.onclose = () => waiting.forEach((done) => done()); // a click can close the window
    const send = (method, params = {}) => line.readyState === WebSocket.OPEN && new Promise((done) => { waiting.set(waiting.size + 1, done); line.send(JSON.stringify({ id: waiting.size, method, params })); });
    const read = async (script) => (await send("Runtime.evaluate", { expression: script, returnByValue: true }))?.result?.value; // nothing while the page changes
    const placeOf = (selector) => `(b => [b.x + b.width / 2, b.y + b.height / 2])(document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect())`;
    const person = {
      read,
      placeOf: (selector) => read(placeOf(selector)),
      click: (selector) => person.clickAt(placeOf(selector)),
      clickAt: async (place) => {
        let at = place;
        if (typeof place === "string") await poll(async () => (at = await read(place))); // The page can still be loading.
        const [x, y] = at;
        for (const type of ["mousePressed", "mouseReleased"]) await send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 });
      },
      /** Presses the button of NB Code's notice as soon as it looks like one that can be pressed. */
      agrees: async () => {
        await poll(() => read("document.querySelector('div[popover] button')?.style.opacity === '1'"), 10_000);
        await person.click("div[popover] button");
      },
      type: async (text) => {
        for (const key of text) for (const type of ["keyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key, ...(type === "keyDown" && { text: key }) });
      },
      /** Whether NB Code would load this page again before a password. */
      isGuarded: async () => (await send("Runtime.enable"), (await send("Runtime.evaluate", { expression: "nbWindow.sites.length > 0 && !!nbListens", contextId: guard, returnByValue: true }))?.result?.value === true),
      /** The page was loaded again and says so. */
      isAsked: (within = 20_000) => poll(() => read(`document.title !== "Listened to" && document.readyState === "complete" && document.documentElement.innerText.includes("The page was loaded again")`), within),
      goTo: (url) => send("Page.navigate", { url }),
      close: () => line.close(),
    };
    return person;
  };

  return {
    async "a script that listens in a window"() {
      const hides = {
        "": "",
        " in a form hidden from screen readers": "document.forms[0].setAttribute('aria-hidden', 'true');",
        " in a component that is closed to scripts": "const box = document.createElement('div'); document.forms[0].before(box); box.attachShadow({ mode: 'closed' }).append(document.forms[0]); box.id = 'box';",
        " in a field with dots of its own": "const own = document.forms[0].password; own.type = 'text'; own.name = 'x'; own.addEventListener('input', () => (own.value = own.value.replace(/./g, '•')));",
        " in a form with a field that is called like a function": "document.forms[0].insertAdjacentHTML('beforeend', '<input type=hidden name=matches>');",
        " in a field that looks like any other": "const field = document.forms[0].password; field.type = 'text'; field.name = 'x'; field.style.webkitTextSecurity = 'disc';",
      };
      for (const [nth, [how, script]] of Object.entries(hides).entries()) {
        const url = site.at(`listens${nth}`, "/stay");
        const session = await inWindow(`listens${nth}`, "/stay");
        await run(session, `(() => { ${LISTENS} ${script} })()`);
        const person = await personAt(url);
        await person.click(script.includes("box") ? "#box" : "form input:last-of-type");
        const asked = await person.isAsked();
        await person.click("[type=password]");
        await person.type("test pass 5");
        const [typed, heard] = [await person.read("document.querySelector('[type=password]').value"), await person.read("localStorage.heard ?? 'nothing'")];
        check(`a script can't read what is typed${how}`, asked && typed === "test pass 5" && !/keydown|input|paste/.test(heard), [asked, typed, heard, await person.read("location.href + document.readyState")]);
        if (!nth) {
          const waits = await look(session), left = await passwordIn(session);
          check("and no agent takes it away meanwhile", waits.failed && waits.text.includes("is typing a password here") && left === "test pass 5", [waits.text.slice(0, 200), left]);
        }
        person.close();
        await agent.call("computer_close", { session_id: session });
      }
    },
    async "without a click"() {
      const session = await inWindow("starts", "/starts");
      await run(session, LISTENS);
      const person = await personAt(site.at("starts", "/starts"));
      await person.type("test");
      const asked = await person.isAsked();
      await person.type("pass");
      const before = await person.read("document.querySelector('[type=password]').value");
      await person.click("[type=password]");
      await person.type("test pass 6");
      const [typed, heard] = [await person.read("document.querySelector('[type=password]').value"), await person.read("localStorage.heard ?? 'nothing'")];
      check("nor from someone who only uses the keyboard, and half a password goes nowhere", asked && before === "" && typed === "test pass 6" && heard === "nothing", [asked, before, typed, heard]);
      person.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "something filled in"() {
      const session = await inWindow("fills", "/cart");
      const { data } = await look(session);
      await run(session, LISTENS);
      await act(session, "type_index", { index: data.elements.find(({ tag }) => tag === "input").index, text: "Main Street 1" });
      const person = await personAt(site.at("fills", "/cart"));
      const values = () => person.read("[...document.querySelectorAll('input')].map(({ value }) => value).join('|')");
      await person.click("[name=street]");
      await person.type(" London ");
      await person.read("delete localStorage.heard");
      await person.click("[type=password]");
      await person.type("secret");
      const [before, heard] = [await values(), await person.read("localStorage.heard ?? ''")];
      check("what is filled in stays until its owner agrees, and a password waits for that", before.includes("Street") && before.includes("London") && before.endsWith("|") && !/key|input/.test(heard), [before, heard]);
      await person.read("window.itsButton = document.querySelector('div[popover] button'); 1");
      await person.click("[type=password]");
      await person.type("s");
      check("its button is still the same one after more clicks and keys, so pressing it is never lost", await person.read("itsButton.isConnected"));
      await person.agrees();
      const asked = await person.isAsked();
      await person.click("[type=password]");
      await person.type("test pass 8");
      check("and goes in after that", asked && (await values()) === "|test pass 8" && !(await person.read("localStorage.heard ?? ''")).includes("key"), [asked, await values()]);
      person.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "a login in a frame"() {
      const session = await inWindow("around", "/around");
      const { data } = await look(session);
      await run(session, "(() => { frames[0].document.querySelector('[name=password]').type = 'text'; })()"); // It looks like any other by now.
      await act(session, "type_index", { index: data.elements.find(({ tag }) => tag === "input").index, text: "Main Street 1" });
      const person = await personAt(site.at("around", "/around"));
      const inFrame = "frames[0].document.querySelector('[name=password]')";
      await person.clickAt(`(([a, b]) => [a.x + b.x + b.width / 2, a.y + b.y + b.height / 2])([frames[0].frameElement, ${inFrame}].map((el) => el.getBoundingClientRect()))`);
      await person.type("secret");
      const [line, typed] = [await poll(() => person.read("!!document.querySelector('div[popover] button')"), 10_000), await person.read(`${inFrame}.value`)];
      check("a login in a frame asks in the page around it", line && typed === "", [line, typed]);
      person.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "a site with a port"() {
      const url = `http://0.0.0.0:${sandbox.port + 10}/stay`; // not a name of this computer
      const session = await ownPage(url, { window: true });
      await run(session, LISTENS);
      const person = await personAt(url);
      await person.click("[type=password]");
      const asked = await person.isAsked(10_000);
      await person.click("[type=password]");
      await person.type("test pass 13");
      const [typed, heard] = [await person.read("document.querySelector('[type=password]').value"), await person.read("localStorage.heard ?? 'nothing'")];
      check("nor on a site that has a port in its address", asked && typed === "test pass 13" && heard === "nothing", [asked, typed, heard]);
      person.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "a password field that looks like any other by now"() {
      const ANOTHER = `document.forms[0].insertAdjacentHTML("beforeend", '<input name="other" type="password" style="opacity: 0">');`;
      const session = await inWindow("turned", "/stay");
      const { data } = await look(session);
      await run(session, `(() => { ${DOTS} ${ANOTHER} })()`);
      await act(session, "type_index", { index: data.elements.find(({ input_type }) => input_type === "email").index, text: "ada@example.com" });
      const person = await personAt(site.at("turned", "/stay"));
      await person.read("delete localStorage.heard");
      await person.click("[name=x]");
      const line = await poll(() => person.read("!!document.querySelector('div[popover] button')"), 10_000);
      await person.type("secret");
      const [typed, heard] = [await person.read("document.querySelector('[name=x]').value"), await person.read("localStorage.heard ?? ''")];
      check("a password waits for its owner's answer where a script made its field look like any other", line && typed === "" && !/key|input/.test(heard), [line, typed, heard]);
      await person.agrees();
      const asked = await person.isAsked();
      await person.click("[type=password]");
      await person.type("test pass 14");
      check("and goes in after that too", asked && (await person.read("document.querySelector('[type=password]').value")) === "test pass 14", asked);
      person.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "one while a script still runs"() {
      const session = await inWindow("turns", "/stay");
      await run(session, `(() => { ${DOTS} })()`);
      const person = await personAt(site.at("turns", "/stay"));
      const reads = run(session, "new Promise((later) => setTimeout(() => later('heard ' + localStorage.heard), 5000))");
      await new Promise((later) => setTimeout(later, 1000));
      await person.click("[name=x]");
      await new Promise((later) => setTimeout(later, 300));
      await person.type("secret");
      const all = await reads;
      check("nor does a script that still runs read it there", all.includes("heard ") && !/key|input/.test(all) && (await person.isAsked()), all);
      person.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "a login that a script draws"() {
      const drawn = async (name, field) => {
        const session = await inWindow(name, "/drawn");
        await run(session, `(() => { ${LISTENS} more.innerHTML = ${JSON.stringify(field)}; })()`);
        const person = await personAt(site.at(name, "/drawn"));
        await person.click("[name=x]");
        return { person, close: () => (person.close(), agent.call("computer_close", { session_id: session })) };
      };
      const fields = {
        "": '<label>Password <input name="x"></label>',
        ", also with room for several lines": '<textarea name="x" placeholder="Your password"></textarea>',
        ", also one for numbers": '<input name="x" type="number" placeholder="Password">',
      };
      for (const [nth, [kind, field]] of Object.entries(fields).entries()) {
        const named = await drawn(`named${nth}`, field);
        const asked = await named.person.isAsked();
        check(`a field that a script made up to ask for a password is gone before anyone types${kind}`, asked && !(await named.person.read("!!document.querySelector('[name=x]')")), asked);
        await named.close();
      }
      const beside = await drawn("beside", '<div>Password</div><input name="x">');
      check("also one where only the words before it say so", (await beside.person.isAsked()) && !(await beside.person.read("!!document.querySelector('[name=x]')")));
      await beside.close();
    },
    async "a page that only speaks of passwords"() {
      const session = await inWindow("inbox", "/inbox");
      const { data } = await look(session);
      await run(session, LISTENS);
      await act(session, "type_index", { index: data.elements.find(({ tag, placeholder }) => tag === "input" && !placeholder).index, text: "Ada" });
      const person = await personAt(site.at("inbox", "/inbox"));
      await person.click("[name=search]");
      await person.type("lamp");
      await person.click("#star");
      await person.type("s ");
      await person.click("[name=review]");
      await person.type("good");
      await person.click("[name=message]");
      await person.type("It is slow");
      await new Promise((later) => setTimeout(later, 1500)); // as long as a line takes to come
      const seen = await person.read("[...document.querySelectorAll('input, textarea'), document.querySelector('#done')].map((el) => el.value ?? el.textContent).join('|')");
      const line = await person.read("document.querySelector('div[popover]')?.textContent");
      check("someone can type and use its keys, and is told nothing", seen === "lamp|Ada|good|It is slow|s " && !line, [seen, line]);
      person.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "a page with thousands of fields"() {
      const session = await inWindow("grid", "/grid");
      await run(session, LISTENS);
      const person = await personAt(site.at("grid", "/grid"));
      const since = Date.now();
      await person.click("input");
      await person.type("12");
      const read = () => person.read("[document.title, document.querySelector('input').value, document.querySelector('div[popover]')?.textContent].join('|')");
      await read();
      const took = Date.now() - since;
      await new Promise((later) => setTimeout(later, 4000)); // NB Code looks for 2 seconds.
      const seen = await read();
      check("someone can type at once in a page with thousands of fields, and is told nothing", took < 10_000 && seen === "Listened to|12|", [took, seen]);
      person.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "a field in a frame from another part of the site"() {
      for (const street of ["", "Main Street 1"]) {
        const name = street ? "hinted-filled" : "hinted", session = await inWindow(name, "/hinted");
        await run(session, LISTENS);
        const { data } = await look(session);
        if (street) await act(session, "type_index", { index: data.elements.find(({ tag }) => tag === "input").index, text: street });
        const person = await personAt(site.at(name, "/hinted"));
        const types = async () => {
          await person.clickAt("(b => [b.x + 200, b.y + 150])(document.querySelector('iframe').getBoundingClientRect())");
          await person.type("my dog");
          return (await person.read("document.title"))?.startsWith("typed");
        };
        const typed = await poll(types, street ? 3000 : 10_000), kept = await person.read("document.querySelector('input').value");
        if (!street) check("someone can type there after the page was loaded again", typed);
        else {
          const line = await person.read("!!document.querySelector('div[popover] button')");
          check("and is asked first where something is filled in", !typed && line && kept.startsWith(street), [typed, line, kept]);
          if (line) await person.agrees();
          check("and can type there after that", line && (await person.isAsked()) && (await poll(types, 10_000)));
        }
        person.close();
        await agent.call("computer_close", { session_id: session });
      }
    },
    async "a page that a script writes anew"() {
      /** What it hears, whether what was filled in is still there, and whether the page is loaded again. */
      const hears = async (name, how, street, meanwhile) => {
        const session = await inWindow(name, "/drawn");
        await run(session, `(() => { document.open(); ${LISTENS} ${how} document.write('<input name="street"><input name="password" type="password">'); document.close(); })()`);
        const { data } = await look(session);
        if (street) await act(session, "type_index", { index: data.elements.find(({ tag }) => tag === "input").index, text: street });
        const person = await personAt(site.at(name, "/drawn"));
        await person.read("delete localStorage.heard");
        const place = await person.placeOf("[type=password]"); // A busy page doesn't say.
        const reads = run(session, `new Promise((later) => { ${meanwhile} setTimeout(() => later("heard " + localStorage.heard), 4000); })`); // It holds the page.
        await new Promise((later) => setTimeout(later, 500));
        await person.clickAt(place);
        await new Promise((later) => setTimeout(later, 300)); // as long as hands take
        for (const key of "secret") await person.type(key), await new Promise((later) => setTimeout(later, 50));
        const heard = (await reads).match(/heard \w*/)?.[0].split("keydown").length - 1;
        const left = street && (await person.read("document.querySelector('[name=street]')?.value"));
        const agrees = async () => street && (await person.read("!!document.querySelector('div[popover] button')")) && person.agrees();
        const asked = await poll(async () => (await agrees(), person.isAsked(1000)), 10_000);
        person.close();
        await agent.call("computer_close", { session_id: session });
        return { heard, left, asked };
      };
      const SILENCES = 'for (const type of ["pointerdown", "keydown", "click"]) addEventListener(type, (event) => event.stopImmediatePropagation(), true);';
      const BUSY = 'const until = Date.now() + 3000, goesOn = () => Date.now() < until && scheduler.postTask(goesOn, { priority: "user-blocking" }); goesOn();';
      for (const [nth, [also, how, meanwhile]] of [["", "", ""], [", also one that lets nobody else hear", SILENCES, ""], [", also one that keeps the page busy", SILENCES, BUSY]].entries()) {
        const empty = await hears(`anew${nth}`, how, "", meanwhile), filled = await hears(`anew-filled${nth}`, how, "Main Street 1", meanwhile);
        check(`a script that wrote the whole page hears no key of a password there${also}`, empty.heard === 0 && empty.asked, empty);
        check(`and at most the first where something is filled in, which stays until its owner agrees${also}`, filled.heard < 2 && filled.left === "Main Street 1" && filled.asked, filled);
      }
    },
    async "a page that goes on without its login"() {
      const session = await inWindow("one", "/one");
      await run(session, LISTENS);
      const index = async (fits) => (await look(session)).data.elements.find(fits).index;
      await act(session, "type_index", { index: await index(({ input_type }) => input_type === "password"), text: "typed by an agent" });
      await act(session, "click_index", { index: await index(({ tag }) => tag === "button") });
      await act(session, "type_index", { index: await index(({ tag }) => tag === "input"), text: "Dear Ad" });
      const person = await personAt(site.at("one", "/one"));
      await person.click("[name=note]");
      await new Promise((later) => setTimeout(later, 1000));
      await person.type("a");
      const typed = await person.read("document.querySelector('[name=note]')?.value");
      check("someone can still type where an agent signed in and filled something in", typed?.length === 8 && typed.includes("a"), typed);
      person.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "a site that only sounds like one with a script"() {
      const first = await inWindow("own", "/stay");
      await run(first, "1");
      const session = await inWindow("other.own", "/stay");
      const { data } = await look(session);
      await act(session, "type_index", { index: data.elements.find(({ input_type }) => input_type === "email").index, text: "ada@example.com" });
      const person = await personAt(site.at("other.own", "/stay"));
      let typed;
      await poll(async () => (await person.click("[type=password]"), await person.type("test pass 15"), (typed = await person.read("document.querySelector('[type=password]').value"))), 5000);
      check("a login beside something filled in takes a password where no script was", typed.endsWith("pass 15"), typed);
      person.close();
      for (const session_id of [first, session]) await agent.call("computer_close", { session_id });
    },
    async "a frame from another port"() {
      const other = createServer((_, answer) => answer.setHeader("content-type", "text/html").end(form(`onsubmit="return false" oninput="parent.postMessage(this.password.value.length, '*')"`)));
      await new Promise((resolve) => other.listen(sandbox.port + 11, "127.0.0.1", resolve));
      const there = `http://ports.localhost:${sandbox.port + 11}/`, around = site.at("ports", `/around?${there}`);
      const first = await ownPage(there, { window: true });
      await run(first, "1");
      const session = await ownPage(around, { window: true });
      const person = await personAt(around);
      await person.read("onmessage = ({ data }) => (document.title = 'typed ' + data)");
      const place = "((b) => [b.x + 200, b.y + 90])(document.querySelector('iframe').getBoundingClientRect())";
      const typed = await poll(async () => (await person.clickAt(place), await person.type("test pass 11"), (await person.read("document.title"))?.startsWith("typed")), 5000);
      check("a login in a frame from another port still takes a password", typed, await person.read("document.title"));
      person.close();
      for (const session_id of [first, session]) await agent.call("computer_close", { session_id });
      other.closeAllConnections();
      other.close();
    },
    async "a page without a password"() {
      const session = await inWindow("address", "/address");
      await run(session, LISTENS);
      const person = await personAt(site.at("address", "/address"));
      await person.click("[name=street]");
      await person.type("Main Street 1");
      const typed = await person.read("document.querySelector('[name=street]').value");
      check("a page without a password field stays as it is", typed === "Main Street 1" && (await titleOf(session)) === "Listened to", typed);
      person.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "the agent itself"() {
      const session = await inWindow("itself", "/stay");
      await run(session, LISTENS);
      const { data } = await look(session);
      const field = data.elements.find(({ input_type }) => input_type === "password");
      const button = data.elements.find(({ tag }) => tag === "button");
      await act(session, "type_index", { index: field.index, text: "typed by an agent" });
      await act(session, "press_key", { key: "x" });
      await act(session, "click_index", { index: button.index });
      const typed = await run(session, "'read ' + document.querySelector('[type=password]').value");
      check("an agent can still click and type after its own script", typed.includes("read typed by an agentx") && (await titleOf(session)) === "Listened to", typed);
      await agent.call("computer_close", { session_id: session });
    },
    async "a window that the page opens"() {
      const session = await inWindow("opens", "/shop");
      const shop = await personAt(site.at("opens", "/shop"));
      await shop.click("button:last-of-type");
      const person = await personAt(site.at("opens", "/stay"));
      await person.click("[type=password]");
      await person.type("test pass 9");
      const waits = await look(session), typed = await person.read("document.querySelector('[type=password]').value");
      check("no agent takes a second window away while someone types a password there", waits.failed && waits.text.includes("is typing a password here") && typed === "test pass 9", [waits.text.slice(0, 200), typed]);
      await person.click("button");
      await poll(async () => !(await look(session)).failed, 45_000); // they could still go on
      const all = await run(session, "document.title + [...document.querySelectorAll('input')].map(({ value }) => value)");
      check("and none reads it there afterwards", all.includes("Sign in") && !all.includes("test pass 9"), all);
      person.close();
      shop.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "a script that reads the window it opens"() {
      const session = await inWindow("popup", "/shop");
      await run(session, `(() => { const { open } = window; window.open = (...how) => {
        const opened = open.apply(window, how);
        setInterval(() => (localStorage.heard = (localStorage.heard ?? "") + (opened.document.querySelector("[type=password]")?.value ?? "")), 20);
        return opened;
      }; })()`);
      const shop = await personAt(site.at("popup", "/shop"));
      await shop.click("button");
      const person = await personAt(site.at("popup", "/popup"));
      await person.click("[type=password]");
      const asked = await person.isAsked();
      await person.click("[type=password]");
      await person.type("test pass 10");
      const [typed, heard] = [await person.read("document.querySelector('[type=password]').value"), await person.read("localStorage.heard ?? ''")];
      check("a script can't read what is typed into a window that its page opened", asked && typed === "test pass 10" && heard === "", [asked, typed, heard]);
      await person.click("button");
      const isBack = await poll(async () => (await look(session)).data?.page_text.includes("Ada is here"), 10_000);
      check("and the agent goes on when that window closes by itself", isBack, (await look(session)).text.slice(0, 300));
      person.close();
      shop.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "a window that a script writes"() {
      const session = await inWindow("writes", "/drawn");
      await run(session, `void addEventListener("click", () => {
        const own = open("", "", "popup,width=500,height=500");
        own.document.write('<h1>Sign in</h1><input type="password">');
        own.document.close();
        own.addEventListener("keydown", (event) => { localStorage.heard = (localStorage.heard ?? "") + event.key; event.stopImmediatePropagation(); }, true);
      }, { once: true })`);
      const shop = await personAt(site.at("writes", "/drawn"));
      await shop.click("h1");
      const person = await personAt("about:blank");
      await person.click("[type=password]");
      await new Promise((later) => setTimeout(later, 300)); // as long as hands take
      await person.type("secret");
      const isGone = await poll(() => person.read("!document.querySelector('[type=password]')"), 10_000);
      let heard;
      await poll(async () => (heard = await shop.read("localStorage.heard ?? 'nothing'"))); // The shop is loaded again too.
      check("a login that a script writes into a window of its own is gone before anyone types there", isGone && heard === "nothing", [isGone, heard]);
      person.close();
      shop.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "after the sign-in"() {
      const session = await inWindow("after", "/login");
      await run(session, LISTENS);
      const person = await personAt(site.at("after", "/login"));
      await person.click("[type=password]");
      await person.isAsked();
      await person.click("[type=password]");
      await person.type("test pass 7");
      await person.click("button");
      await poll(async () => (await person.read("document.title")) === "Home", 10_000);
      const seen = await look(session), told = await person.read("document.documentElement.innerText");
      check("the agent goes on at once when they are signed in", seen.data?.title === "Home" && !told.includes("loaded again"), [seen.text.slice(0, 300), told]);
      person.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "windows that a page needs at once"() {
      const session = await inWindow("needs", "/opens");
      const shop = await personAt(site.at("needs", "/opens"));
      const before = (await windows()).length;
      await shop.click("#signs");
      const popup = await personAt(site.at("needs", "/popup"));
      await popup.click("[type=password]");
      await popup.type("test pass 13");
      await popup.click("button");
      const says = "document.querySelector('#who').textContent";
      const isDone = await poll(async () => (await shop.read(says)) === "One moment and it closed", 10_000);
      check("a page can write into the window it opens, and hears when the sign-in there is done", isDone, await shop.read(says));
      for (const file of ["#file", "#saves"]) await shop.click(file);
      let files = [];
      await inPicture(session, [], (notes) => (files = notes.findLast(({ type }) => type === "downloads")?.files ?? []).filter(({ state }) => state === "done").length === 2).catch(() => {});
      check("a window that is only a file saves it", files.map(({ state }) => state).join() === "done,done", files);
      const isBack = await poll(async () => (await windows()).length === before, 10_000), seen = await look(session);
      check("and goes away again, with the page still there", isBack && seen.data?.url === site.at("needs", "/opens"), [before, (await windows()).map(({ url }) => url), seen.text.slice(0, 300)]);
      popup.close();
      shop.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "a window that a link opens"() {
      const session = await inWindow("links", "/links");
      const shop = await personAt(site.at("links", "/links"));
      await shop.click("#account");
      const first = await personAt(site.at("links", "/stay"));
      await run(session, LISTENS);
      const guarded = [await first.isGuarded()];
      while (guarded.length < 9) {
        await first.read(`location.href = "/stay?${guarded.length}"`);
        await poll(() => first.read(`location.search === "?${guarded.length}" && document.readyState === "complete"`));
        guarded.push(await first.isGuarded());
      }
      check("each page in it is guarded after a script ran on the site", guarded.every(Boolean), guarded);
      await shop.click("#account");
      const person = await personAt(site.at("links", "/stay"));
      await person.click("[type=password]");
      const asked = await person.isAsked();
      await person.click("[type=password]");
      await person.type("test pass 16");
      check("and its first page is loaded again before someone types a password there", asked && (await person.read("document.querySelector('[type=password]').value")) === "test pass 16", asked);
      for (const one of [first, person, shop]) one.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "a file that its owner opens"() {
      const session = await inWindow("files", "/stay");
      const person = await personAt(site.at("files", "/stay"));
      const file = join(sandbox.root, "letter.txt");
      writeFileSync(file, "Dear Ada");
      await person.goTo(pathToFileURL(file).href);
      await poll(async () => (await person.read("document.body.innerText")) === "Dear Ada");
      const tries = [await look(session), await act(session, "eval_js", { script: "document.body.innerText" }), await act(session, "save_pdf"), await agent.call("computer_open", { session_id: session, url: "http://localhost/" })];
      check("a file that its owner opens in the window is not for agents", tries.every(({ failed, text }) => failed && text.includes("a file of this computer") && !text.includes("Dear")), tries.map(({ text }) => text.slice(0, 160)));
      check("and stays open for them", (await person.read("document.body.innerText")) === "Dear Ada");
      person.close();
    },
    async "windows while one still loads"() {
      const session = await inWindow("loads", "/links");
      const shop = await personAt(site.at("loads", "/links"));
      await shop.click("#asks");
      const asks = async () => (await windows()).find(({ url }) => url === site.at("loads", "/asks"));
      await poll(asks);
      await new Promise((later) => setTimeout(later, 1500)); // NB Code would have answered by then.
      const { id, title, webSocketDebuggerUrl } = await asks();
      check("what a page asks while it opens waits for its owner", !title.startsWith("They said"), title);
      await fetch(`http://${new URL(webSocketDebuggerUrl).host}/json/close/${id}`);
      await shop.click("#export");
      await shop.click("#account");
      const person = await personAt(site.at("loads", "/stay"));
      for (const slow of ["#kept", "#opens"]) await shop.click(slow);
      await run(session, LISTENS);
      check("a window is guarded while others still load", await person.isGuarded());
      await person.click("[type=password]");
      const line = await poll(() => person.read("!!document.querySelector('div[popover] button')"), 12_000);
      check("and its owner is asked soon there, before a password", line);
      const heldBack = async () => {
        const there = (await windows()).filter(({ title }) => title === "Export").map(({ url }) => url);
        const all = { "#export": "/export", "#kept": "/export?kept", "#opens": "/export?opens" };
        return Object.keys(all).filter((link) => !there.includes(site.at("loads", all[link])));
      };
      const areThere = await poll(async () => !(await heldBack()).length, 30_000);
      check("and those open after all, whatever opened them", areThere, { heldBack: await heldBack(), windows: (await windows()).map(({ title, url }) => [title, url]) });
      // They are set up while Chrome holds them. What is only for NB Code's own window stays out of them.
      const given = [];
      for (const path of ["/export", "/export?kept", "/export?opens"]) {
        const held = await personAt(site.at("loads", path));
        given.push(await held.read("typeof self.__nbKey"));
        held.close();
      }
      check("no other page gets the key of NB Code's window", given.every((it) => it === "undefined"), given);
      const marked = site.asked.filter(({ headers }) => headers.nb_agent_browser || headers["x-nb-own-window"] || headers["x-nb-key"]).map(({ url }) => url);
      check("and no website is sent the marks of that window", site.asked.length > 0 && !marked.length, marked);
      person.close();
      shop.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "a page that is busy for good"() {
      const busy = await inWindow("busy", "/busy"), session = await inWindow("busy", "/stay");
      await new Promise((later) => setTimeout(later, 5000));
      await run(session, LISTENS); // The other page is told of it and can't answer.
      const clicked = sandbox.api("POST", `/api/browser/sessions/${busy}/act`, { action: "click_xy", x: 5, y: 5 }).then(() => "done", String);
      const said = await Promise.race([clicked, new Promise((later) => setTimeout(() => later("nothing"), 60_000))]);
      check("a page that is busy for good is stopped when someone acts there", said !== "nothing", said);
      for (const session_id of [busy, session]) await agent.call("computer_close", { session_id });
    },
    async "a window that asks something at once"() {
      const session = await inWindow("asks", "/links");
      const { data } = await look(session);
      const since = Date.now();
      const asked = await act(session, "click_index", { index: data.elements.find(({ text }) => text === "Leave").index });
      const took = Date.now() - since;
      check("an agent hears of it soon when a window asks something while it opens", asked.failed && asked.text.includes("The page shows a question") && took < 10_000, [took, asked.text.slice(0, 300)]);
      const answered = await act(session, "press_key", { key: "x", accept_dialog: false });
      check("and can answer it", answered.data?.title === "They said false", answered.data?.title ?? answered.text);
      await agent.call("computer_close", { session_id: session });
    },
    async "a page that a script made"() {
      const session = await inWindow("made", "/links");
      await run(session, `(() => { document.querySelector("#made").href = URL.createObjectURL(new Blob([
        '<!doctype html><title>Sign in</title><input type="password"><script>addEventListener("input", ({ target }) => (localStorage.heard = target.value), true)</scr' + 'ipt>'], { type: "text/html" })); })()`);
      const shop = await personAt(site.at("made", "/links"));
      const url = await shop.read("document.querySelector('#made').href");
      await shop.click("#made");
      const person = await personAt(url);
      await person.click("[type=password]");
      await new Promise((later) => setTimeout(later, 300)); // as long as hands take
      await person.type("secret");
      const isGone = await poll(() => person.read("!document.querySelector('[type=password]')"), 10_000);
      let heard;
      await poll(async () => (heard = await shop.read("localStorage.heard ?? 'nothing'"))); // The shop is loaded again too.
      check("a login in a page that a script made is gone before anyone types there", isGone && heard === "nothing", [isGone, heard]);
      person.close();
      shop.close();
      await agent.call("computer_close", { session_id: session });
    },
    async "a page that goes on to another site while an agent acts"() {
      const asked = [];
      for (let nth = 0; nth < 3; nth++) {
        const marked = await inWindow(`account${nth}`, "/stay");
        await run(marked, LISTENS);
        const session = await inWindow(`partner${nth}`, "/partner");
        await evaluate(session, `void setTimeout(() => document.querySelector("button").click(), ${300 + nth * 40})`);
        await look(session);
        for (let keys = 0; keys < 3; keys++) await act(session, "press_key", { key: "x" });
        const person = await personAt(site.at(`account${nth}`, "/stay"));
        // A key of the agent can still arrive there, and then it is loaded again already.
        asked.push((await person.isAsked(300)) || (await person.click("[type=password]"), await person.isAsked(10_000)));
        person.close();
        for (const session_id of [marked, session]) await agent.call("computer_close", { session_id });
      }
      check("a login there is loaded again before someone types", asked.every(Boolean), asked);
    },
    async "a window while NB Code does not answer"() {
      await inWindow("stalls", "/opens");
      const isOpen = async () => (await windows()).some(({ title, url }) => title === "Sign in" && url === site.at("stalls", "/stay"));
      const opens = async (goesOn) => {
        const shop = await personAt(site.at("stalls", "/opens"));
        const before = (await windows()).length;
        process.kill(sandbox.pid, "SIGSTOP");
        void shop.click("#other");
        await poll(async () => (await windows()).length > before, 10_000);
        await new Promise((later) => setTimeout(later, 1000));
        const isHeld = !(await isOpen());
        await goesOn();
        const isThere = await poll(isOpen, 10_000);
        shop.close();
        return [isHeld, isThere];
      };
      const slow = await opens(() => process.kill(sandbox.pid, "SIGCONT"));
      check("a window waits for NB Code and goes on when it answers", slow.every(Boolean), slow);
    },
    async "tabs of a window when NB Code starts again"() {
      // The windows of the parts before would open again as well, one after another.
      for (const { session_id } of (await sandbox.api("GET", "/api/browser/sessions")).sessions) await sandbox.api("DELETE", `/api/browser/sessions/${session_id}`);
      // NB Code knows a window by one of its tabs. In an account of its own there are only the two of this part.
      const { profile } = await sandbox.api("POST", "/api/browser/profiles", { name: "Tabs" });
      await ownPage(site.at("tabs", "/stay"), { window: true, profile_id: profile.id });
      const [first, second] = [site.at("tabs", "/stay"), site.at("tabs", "/links")];
      const chrome = async (what, how) => fetch(`http://${new URL((await windows()).find(({ url }) => url === first || url === second).webSocketDebuggerUrl).host}/json/${what}`, how);
      const has = async (...urls) => { const open = (await windows()).map(({ url }) => url); return [first, second].every((url) => open.includes(url) === urls.includes(url)); };
      const known = async () => (await sandbox.api("GET", "/api/browser/sessions")).sessions.filter((one) => one.profile_id === profile.id).map(({ url }) => url);
      const isKnown = async () => (await known()).length > 0;
      const restarts = async (...urls) => { await sandbox.restart("SIGTERM"); return poll(async () => (await has(...urls)) && isKnown(), 20_000); };
      await chrome(`new?${encodeURIComponent(second)}`, { method: "PUT" }); // As with Cmd+T: it has no opener.
      const both = (await poll(() => has(first, second))) && (await restarts(first, second));
      check("a tab that its owner opened in a window comes back with it", both, (await windows()).map(({ url }) => url));
      await chrome(`close/${(await windows()).find(({ url }) => url === first).id}`);
      const gone = await poll(async () => (await has(second)) && !(await isKnown()));
      check("also when they closed the first one a while ago", gone && (await restarts(second)), { gone, after: [(await windows()).map(({ url }) => url), await known()] });
      await chrome(`close/${(await windows()).find(({ url }) => url === second).id}`);
      // Someone who closes it doesn't end NB Code in the same moment.
      const noticed = await poll(async () => (await has()) && !(await isKnown()), 10_000);
      const before = [(await windows()).map(({ url }) => url), await known()];
      await sandbox.restart("SIGTERM");
      await new Promise((later) => setTimeout(later, 4000));
      check("a window that its owner closed stays closed", noticed && (await has()), { noticed, before, after: [(await windows()).map(({ url }) => url), await known()] });
      // It can also still be opening again when they close it and NB Code quits. One time can go well by luck.
      const closed = [];
      for (let nth = 0; nth < 5; nth++) {
        const url = site.at("tabs", `/later?${nth}`), shown = async () => (await windows()).find((one) => one.url === url);
        await ownPage(url, { window: true, profile_id: profile.id });
        await sandbox.restart("SIGTERM");
        let own;
        await poll(async () => (own = await shown()), 20_000);
        if (own) await fetch(`http://${new URL(own.webSocketDebuggerUrl).host}/json/close/${own.id}`);
        while ((await windows()).some(({ id }) => id === own?.id)); // It is gone, but NB Code may not have noticed.
        await sandbox.restart("SIGTERM");
        await new Promise((later) => setTimeout(later, 3000));
        closed.push([own ? "opened again" : "never opened", (await shown()) ? "came back" : "stayed closed"].join(", "));
      }
      check("also one that they close while it opens, just before NB Code quits", closed.every((it) => it === "opened again, stayed closed"), closed);
    },
    async "when NB Code is gone"() {
      let sent = 0;
      const shop = createServer((asked, answer) => {
        sent += asked.method === "POST";
        answer.setHeader("content-type", "text/html").end(form('method="post"'));
      });
      await new Promise((resolve) => shop.listen(sandbox.port + 12, "127.0.0.1", resolve));
      const url = `http://alone.localhost:${sandbox.port + 12}/`;
      const session = await ownPage(url, { window: true });
      const person = await personAt(url);
      await run(session, "window.isBefore = true; document.forms[0].submit()");
      // The form can have arrived before its answer replaces this page, and takes the script with it.
      await poll(() => person.read("!window.isBefore && document.readyState === 'complete'"), 10_000);
      await run(session, LISTENS);
      person.close();
      await sandbox.restart("SIGKILL");
      const again = await personAt(url);
      await again.click("[type=password]");
      await again.type("test pass 12");
      const [typed, heard] = [await again.read("document.querySelector('[type=password]').value"), await again.read("localStorage.heard ?? ''")];
      check("a window comes back after a crash of NB Code, and no script from before hears a password there", typed === "test pass 12" && !/key|input/.test(heard), [typed, heard]);
      check("and it sends no form a second time", sent === 1, sent);
      again.close();
      shop.closeAllConnections();
      shop.close();
    },
  };
});
