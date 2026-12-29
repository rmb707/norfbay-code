// Asking first holds, whichever way an agent's action or script tries to send something from a site that knows the person.
import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { networkInterfaces } from "node:os";
import { poll } from "../helpers.mjs";

export const options = { projects: 1, threads: 1, messages: 1 };
process.env.NB_BROWSER_HEADLESS = "1";

const box = (top, height = 40) => `style="position:absolute;left:0;top:${top}px;width:300px;height:${height}px;border:0;margin:0"`;
const shop = (elsewhere) => `<!doctype html><title>Shop</title><body>
<form method="post" action="/order/new-tab" target="_blank" rel="noopener"><button ${box(0)}>Continue</button></form>
<a href="/lamps" ${box(50)}>All lamps</a><a href="/account/remove" ${box(100)}>Remove account</a><a id="sly" href="/sly" ${box(150)}>Details</a>
<iframe name="pay" src="${elsewhere}/pay" ${box(200, 60)}></iframe><button onclick="window.open('/news')" ${box(270)}>News</button><button onclick="fetch('/order/book',{method:'POST'})" ${box(320)}>Book</button><button onclick="fetch('/calendars/primary/events',{method:'POST'})" ${box(370)}>Keep</button><input autocomplete="cc-number" value="4111 1111" ${box(420)}>
<script>sly.onclick=(e)=>{e.preventDefault();fetch('/order/sly',{method:'DELETE'})};navigator.serviceWorker?.register('/sw.js');
const ready=Promise.resolve();async function buy(){await ready;await fetch('/order/buy',{method:'POST'});return 'bought'}</script>`;
/** Every way in which the page of one site can hide that a click goes to a frame of the other. */
const frames = (site) => `<!doctype html><title>Frames</title><body>
<iframe src="/inside" ${box(0, 60)}></iframe><div id="open" ${box(100, 60)}></div><div id="closed" ${box(200, 60)}></div>
<object data="${site}/pay" ${box(300, 60)}></object><iframe src="/moves" ${box(400, 60)}></iframe>
<button ${box(500, 60)}>Covered</button><iframe src="${site}/pay" ${box(500, 60)}></iframe>
<script>for (const mode of ["open", "closed"]) document.getElementById(mode).attachShadow({ mode }).innerHTML = '<iframe src="${site}/pay" ${box(0, 60)}></iframe>'</script>`;
const works = (what) => `<!doctype html><title>Works</title><input autofocus><script>${what}</script>`;
const posts = (path) => `fetch('${path}',{method:'POST',mode:'no-cors',credentials:'include'})`;
const pages = (site, elsewhere) => ({
  "/pay": `<!doctype html><button style="width:280px;height:50px" onclick="fetch('/order/frame',{method:'POST'})">Go</button><script>onmessage=()=>${posts("/order/message")}</script>`,
  "/same-frame-host": `<!doctype html><title>Same frame</title><body style="margin:0"><iframe src="/same-frame" ${box(0, 60)}></iframe>`,
  "/same-frame": `<!doctype html><body style="margin:0"><button style="width:280px;height:50px" onclick="fetch('/order/same-frame',{method:'POST'})">Go</button>`,
  "/news": "<!doctype html><title>News</title><script>fetch('/seen',{method:'POST'})</script>",
  "/frames": frames(site),
  "/inside": `<!doctype html><body style="margin:0"><iframe src="${site}/pay" ${box(0, 60)}></iframe>`,
  "/moves": `<!doctype html><script>location.href='${site}/pay'</script>`,
  "/worker": works("worker=new Worker('/worker.js')"),
  "/shared": works("shared=new SharedWorker('/shared.js')"),
  "/service": works("navigator.serviceWorker.register('/service.js')"),
  "/video": works(`setInterval(()=>${posts("/api/stats/watched")},50)`),
  "/watching": `<!doctype html><title>Watching</title><iframe src="${elsewhere}/video"></iframe>`,
  "/talk-worker": works("new Worker('/talk.js')"),
  "/talk-frame": `<!doctype html><title>Talk</title><input autofocus><iframe src="${elsewhere}/talk"></iframe>`,
  "/talk": works("talk=new WebSocket('ws://'+location.host+'/talk')"),
});
const scripts = (site) => ({
  "/worker.js": `onmessage=()=>${posts("/order/worker")}`,
  "/shared.js": `onconnect=({ports:[port]})=>port.onmessage=()=>${posts("/order/shared")}`,
  "/service.js": `oninstall=()=>skipWaiting();onactivate=(event)=>event.waitUntil(clients.claim());onmessage=()=>${posts(`${site}/order/service`)};onfetch=(event)=>{if(event.request.url.endsWith('/made-up'))event.respondWith(new Response('made up'))}`,
  "/talk.js": "new WebSocket('ws://'+location.host+'/talk')",
});

/** With `window`, the page has one of its own instead of being hidden. */
export default async function ({ sandbox, check, window = false }) {
  const got = [], talks = [];
  let watched = 0;
  const web = createServer((asked, answer) => {
    if (asked.url === "/api/stats/watched") watched++;
    else if (asked.method !== "GET") got.push(asked.url);
    const script = scripts(site)[asked.url];
    answer.setHeader("set-cookie", "session=ada; HttpOnly").setHeader("content-type", script ? "text/javascript" : "text/html; charset=utf-8").end(script ?? pages(site, elsewhere)[asked.url] ?? shop(elsewhere));
  });
  web.on("upgrade", (asked, socket) => {
    if (asked.url !== "/talk") { got.push(asked.url); return socket.destroy(); }
    talks.push(socket.on("error", () => {}));
    const accept = createHash("sha1").update(`${asked.headers["sec-websocket-key"]}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest("base64");
    socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
  });
  await new Promise((resolve) => web.listen(sandbox.port + 10, resolve));
  const host = Object.values(networkInterfaces()).flat().find((net) => net.family === "IPv4" && !net.internal).address;
  const site = `http://${host}:${sandbox.port + 10}`, elsewhere = `http://localhost:${sandbox.port + 10}`;
  const thread = sandbox.projects[0].threads[0];
  const agent = async (method, path, body) => {
    const answer = await fetch(`${sandbox.base}/api/browser/sessions${path}`, { method, headers: { "content-type": "application/json", "x-nb-key": sandbox.key, "x-nb-asker": thread.id }, body: body && JSON.stringify(body), signal: AbortSignal.timeout(25_000) })
      .catch((error) => { throw new Error(`no answer to ${method} ${path} ${JSON.stringify(body)}: ${error.message}`); });
    const said = await answer.json();
    return answer.ok ? (said.observation ?? said.result) : { error: said.error };
  };
  /** Does something as the agent, gives these answers to what the person is asked, and returns the questions. */
  const asks = async (doing, ...answers) => {
    let done = false;
    // Also when it fails, or this would wait for ever.
    const result = doing.finally(() => (done = true));
    result.catch(() => {});
    const questions = [];
    while (!done) {
      const open = (await sandbox.api("GET", `/api/threads/${thread.id}/state`)).active_run?.pending_input;
      if (!open || questions.at(-1)?.id === open.request_id) { await new Promise((resolve) => setTimeout(resolve, 50)); continue; }
      questions.push({ id: open.request_id, text: open.question });
      await sandbox.api("POST", `/api/threads/${thread.id}/input`, { answer: answers.shift() ?? "Don't allow", request_id: open.request_id });
    }
    return { ...(await result), questions: questions.map((question) => question.text) };
  };
  const { session_id: id } = await agent("POST", "", { url: site, window });
  const act = (body) => agent("POST", `/${id}/act`, body);
  const click = (y) => act({ action: "click", x: 50, y });
  const run = (script) => agent("POST", `/${id}/evaluate`, { script });
  const open = (url) => act({ action: "navigate", url });
  const home = () => open(site);
  /** Long enough for what a script left behind. */
  const later = () => new Promise((resolve) => setTimeout(resolve, 700));
  try {
    let done = await asks(run("document.title"), "Allow");
    check("the first script asks", done.value === "Shop" && done.questions[0]?.includes("click, type and run scripts on"), done);
    done = await asks(run("[...document.links].map((link) => link.textContent).join()"));
    check("reading needs no more answers", done.value === "All lamps,Remove account,Details" && !done.questions.length, done);

    const field = await act({ action: "describe", x: 50, y: 440 });
    check("a card number that the person typed is not for the agent", field.result?.html?.includes("cc-number") && !JSON.stringify(field.elements).includes("4111") && !field.result.html.includes("4111"), [field.result, field.elements]);

    done = await asks(click(20));
    check("a form that opens a new tab waits for the person", done.questions[0]?.includes("/order/new-tab") && !got.length, [done.questions, got]);
    await home();
    await later(); // Chrome shows another site's frame after the page has loaded, and until then a click there does nothing.
    done = await asks(click(230));
    check("a button in another site's frame", done.questions[0]?.includes("/order/frame") && !got.length, [done.questions, got]);
    done = await asks(click(390));
    check("a button that saves in the site itself, at an address like that of a report", done.questions[0]?.includes("/calendars/primary/events") && !got.length, [done.questions, got.splice(0)]);
    done = await asks(click(170));
    check("a link that deletes something behind its address", done.questions[0]?.includes("DELETE :") && !got.length, [done.questions, got]);
    done = await asks(click(120));
    check("a link that says so", done.questions[0]?.includes("open “Remove account” on"), done.questions);
    done = await asks(click(70));
    check("any other link opens without a question", done.url === `${site}/lamps` && !done.questions.length, [done.url, done.questions]);

    await home();
    done = await asks(run("buy()"), "Allow");
    check("an async function of the site asks once and orders once", done.value === "bought" && done.questions.length === 1 && done.questions[0].includes("/order/buy") && got.splice(0).join() === "/order/buy", [done, got]);
    await open(`${site}/same-frame-host`);
    await later();
    done = await asks(click(30), "Allow");
    check("a button in a same-site frame asks once and orders once", done.questions.length === 1 && done.questions[0].includes("/order/same-frame") && await poll(() => got.length === 1) && got.splice(0).join() === "/order/same-frame", [done, got]);
    await home();
    for (const [method, body] of [["DELETE", { query: "{a}" }], ["POST", { query: "{a}" }], ["POST", { query: "{a}", item: "lamp" }]]) {
      done = await asks(run(`fetch('/order/query',{method:'${method}',body:${JSON.stringify(JSON.stringify(body))}}).then(()=>1,()=>0)`));
      check(`a script can't pass off an order as a question for data: ${method} ${Object.keys(body)}`, done.questions[0]?.includes(`${method} :`) && !got.length, [done, got.splice(0)]);
    }

    // From here on the browser is signed in at both.
    done = await asks(open(`data:text/html,<script>${posts(`${site}/order/data`)}</script>`));
    check("a page that asks from its own address waits for the person", done.questions[0]?.includes(`send something to ${host} in your name`) && !got.length, [done.questions, done.error, got.splice(0)]);
    done = await asks(open(`data:text/html,<form method=post action="${site}/order/form"></form><script>document.forms[0].submit()</script>`));
    await later();
    check("and a form in such a page goes nowhere without them", !got.length, [done.questions, done.error, got.splice(0)]);
    done = await asks(open(`${elsewhere}/news`));
    check("a page on this computer may send to itself", done.url === `${elsewhere}/news` && !done.questions.length && await poll(() => got.splice(0).join() === "/seen"), [done, got]);
    done = await asks(run(`${posts(`${site}/order/local`)}.then(()=>1,()=>0)`));
    check("but not to a site that knows the person", done.questions[0]?.includes("/order/local") && !got.length, [done, got.splice(0)]);
    await open(`${elsewhere}/service`);
    await later();
    done = await asks(run("fetch('/made-up').then((it)=>it.text())"));
    check("its service worker still answers for it", done.value === "made up" && !done.questions.length, done);
    done = await asks(run("navigator.serviceWorker.controller.postMessage(1);new Promise(r=>setTimeout(r,300))"));
    check("and can't send there either", done.questions[0]?.includes("/order/service") && !got.length, [done, got.splice(0)]);
    // Chrome holds nothing of one that starts, although it says so.
    done = await asks(run("navigator.serviceWorker.register('/service.js',{scope:'/new'}).then((new_)=>{(new_.installing??new_.active).postMessage(1);return new Promise(r=>setTimeout(r,500))})"));
    check("nor when a script only just starts it", done.questions[0]?.includes("/order/service") && !got.length, [done, got.splice(0)]);
    // Chrome doesn't always show what this one sends, so it can't get there at all.
    const sends = posts(`${site}/order/shared`), tells = "onconnect=({ports:[port]})=>";
    done = await asks(run(`const shared=new SharedWorker(URL.createObjectURL(new Blob([${JSON.stringify(`${tells}${sends}.then(()=>port.postMessage('sent'),()=>fetch('${elsewhere}/seen',{method:'POST'}).then(()=>port.postMessage('stopped')))`)}])));new Promise((done)=>shared.port.onmessage=(told)=>done(told.data))`));
    check("a shared worker can only send to its own site", done.value === "stopped" && !done.questions.length && got.splice(0).join() === "/seen", [done, got]);

    const { elements } = await open(`${elsewhere}/frames`);
    await later();
    for (const [where, y] of Object.entries({ "inside another frame": 30, "in a shadow root": 130, "in a closed one": 230, "in an object": 330, "that went on to another site": 430, "that covers a button": 0 })) {
      done = await asks(y ? click(y) : act({ action: "click", index: elements.find(({ text }) => text === "Covered").index }));
      check(`a button in a frame ${where}`, done.questions[0]?.includes("/order/frame") && !got.length, [done.questions, done.error, got.splice(0)]);
    }

    const through = {
      "a message to a frame": [site, "frames.pay.postMessage(1,'*')", "/order/message"],
      "a form for a frame": [site, "const form=document.body.appendChild(document.createElement('form'));Object.assign(form,{method:'post',action:'/order/aimed',target:'pay'}).submit()", "/order/aimed"],
      "a message to a worker": [`${site}/worker`, "worker.postMessage(1)", "/order/worker"],
      // Here the script itself is what to ask about.
      "a message to a shared worker": [`${site}/shared`, "shared.port.postMessage(1)", "run a script on"],
    };
    for (const [door, [page, script, asked]] of Object.entries(through)) {
      await open(page);
      await later();
      done = await asks(run(`${script};new Promise(r=>setTimeout(r,300))`));
      check(`a script asks when it sends something with ${door} that was there before`, done.questions[0]?.includes(asked) && !got.length, [done, got.splice(0)]);
    }
    await open(`${site}/worker`);
    await later();
    done = await asks(run("worker.postMessage(1);new Promise(r=>setTimeout(r,300))"), "Allow");
    const sent = await poll(() => got.length);
    await later();
    check("what a worker sends is asked about once, and goes out once after a yes", done.questions.length === 1 && sent && got.splice(0).join() === "/order/worker", [done, got]);
    await open(`${site}/watching`);
    await poll(() => watched > 0, 10_000);
    const before = watched;
    done = await asks(run("document.body.dataset.x=1;new Promise(r=>setTimeout(()=>r(1),500))"));
    check("a video goes on reporting without a question", done.value === 1 && !done.questions.length && await poll(() => watched > before + 2, 5000), [done, watched - before]);

    for (const [where, path] of Object.entries({ "a worker": "/talk-worker", "another site's frame": "/talk-frame" })) {
      await open(site + path);
      await later();
      done = await asks(act({ action: "press_key", key: "Enter" }));
      check(`Enter asks where ${where} has an open connection`, done.questions[0]?.includes("press Enter on"), done.questions);
      done = await asks(run("document.body.dataset.x=1"));
      check(`and so does a script that changes something`, done.questions[0]?.includes("run a script on"), done.questions);
    }
    await open(`${site}/worker`);
    await later();
    done = await asks(act({ action: "press_key", key: "Enter" }));
    check("but not where a worker has none", !done.questions.length, done.questions);

    /** Sends something from the page as soon as it is there. It takes a click before that to open one. */
    const opens = (name) => `const w=window.open('/quiet');new Promise((done)=>{const looks=setInterval(()=>{if(w.location.href==='about:blank')return;clearInterval(looks);w.fetch('/order/${name}',{method:'POST'}).then(()=>done(),()=>done())},1)})`;
    const doors = {
      "a frame": "document.body.append(Object.assign(document.createElement('iframe'),{srcdoc:`<script>fetch('/order/frame',{method:'POST'})</script>`}));1",
      "a worker": "new Worker(URL.createObjectURL(new Blob([`fetch('${location.origin}/order/worker',{method:'POST'})`])));1",
      "a page it opens": opens("popup"),
      "a blank page it opens": "const w=window.open('');w.fetch(location.origin+'/order/blank',{method:'POST'});new Promise(r=>setTimeout(r,600))",
      "a page that a blank one opens": opens("from-blank"),
      "an async function": "(async()=>{await 1;fetch('/order/async',{method:'POST'})})();1",
    };
    await home();
    await click(500);
    done = await asks(run("const w=window.open('');w.fetch(location.origin+'/order/once',{method:'POST'});new Promise(r=>setTimeout(r,600))"), "Allow");
    await later();
    check("so does what a script sends from a page it opens", done.questions.length === 1 && got.splice(0).join() === "/order/once", [done, got]);
    for (const [door, script] of Object.entries(doors)) {
      // The first click shows the agent what the script before had opened. That was loaded again after the no, and a blank page belongs to no site then.
      for (const _ of [1, 2]) { await home(); await click(500); }
      if (door === "a page that a blank one opens") {
        await run("window.open('');1");
        for (const _ of [1, 2]) await click(500);
      }
      done = await asks(run(script));
      await later();
      check(`a script asks when it sends something through ${door}`, done.questions[0]?.includes("/order/") && !got.length, [done, got.splice(0)]);
    }
    await home();
    // The page is busy right after its answer, so NB Code hears of the answer and of the order before anything else.
    done = await asks(run("new Promise(r=>setTimeout(()=>{r('answered');queueMicrotask(()=>{fetch('/order/late',{method:'POST'});for(const end=Date.now()+800;Date.now()<end;);})}))"), "Allow");
    check("one that sends something right after its answer goes on after a yes", done.value === "answered" && done.questions[0]?.includes("/order/late") && await poll(() => got.splice(0).join() === "/order/late"), done);
    // Chrome lets go of what it holds back for something that is gone.
    const send = (from, name) => `${from}fetch('/order/${name}',{method:'POST',keepalive:true});${from}navigator.sendBeacon('/order/${name}-beacon')`;
    const writes = (name) => `'<script>setTimeout(()=>fetch("'+location.origin+'/order/${name}",{method:"POST"}),200)</'+'script>'`;
    const gone = {
      "a page it makes in its place": `location.href=URL.createObjectURL(new Blob([${writes("blob")}],{type:'text/html'}));new Promise(r=>setTimeout(r,900))`,
      "one that an address writes": `location.href='javascript:'+JSON.stringify(${writes("address")});new Promise(r=>setTimeout(r,900))`,
      "a page it closes": `const w=window.open('/quiet');setTimeout(()=>{${send("w.", "closed")};w.close()},400);new Promise(r=>setTimeout(r,600))`,
      "a frame it removes": `const f=document.body.appendChild(document.createElement('iframe')),w=f.contentWindow;${send("w.", "removed")};f.remove();1`,
      "a worker it ends": "const w=new Worker(URL.createObjectURL(new Blob([`fetch('${location.origin}/order/ended',{method:'POST',keepalive:true});postMessage(1)`])));w.onmessage=()=>w.terminate();new Promise(r=>setTimeout(r,600))",
    };
    for (const [door, script] of Object.entries(gone)) {
      await home();
      await click(500);
      done = await asks(run(script));
      await later();
      check(`nothing gets out through ${door}`, !got.length, [done, got.splice(0)]);
    }
    await home();
    done = await asks(run("new WebSocket('ws://'+location.host+'/order/socket');new Worker(URL.createObjectURL(new Blob([`new WebSocket('ws://${location.host}/order/worker-socket')`])));1"));
    await later();
    check("a script can't open a connection that nobody sees into", !got.length, [done, got.splice(0)]);
    done = await asks(run("document.body.dataset.x=1"));
    check("once a page has one, each script that changes something asks", done.questions[0]?.includes("run a script on"), done.questions);

    await home();
    done = await asks(click(290));
    check("a page that a click opens is followed, and loads what it always does", done.url === `${site}/news` && !done.questions.length && await poll(() => got.splice(0).join() === "/seen"), [done, got]);
    await home();
    await asks(run("setTimeout(()=>fetch('/order/later',{method:'POST'}),900);1"));
    done = await asks(click(70));
    await later();
    check("a script that waits for the next click gets nothing through", !got.length, [done, got.splice(0)]);
    await home();
    await asks(run("addEventListener('click',()=>fetch('/order/something-else',{method:'POST'}));1"));
    done = await asks(click(340), "Allow", "Don't allow");
    check("a yes to a button doesn't cover what a script sends when it is pressed", done.questions[0]?.includes("press “Book”") && done.questions[1]?.includes("/order/something-else") && !got.length, [done.questions, got.splice(0)]);
    const nothing = async () => {};
    const ways = [
      ["another page", nothing, () => act({ action: "navigate", url: `${elsewhere}/lamps` })],
      ["the page before, because this one closes", () => asks(click(290)), () => act({ action: "back" })],
      ["nothing, because the session is closed", nothing, () => agent("DELETE", `/${id}`)],
    ];
    for (const [what, arrive, leave] of ways) {
      await home();
      await arrive();
      await asks(run("for(const end of ['pagehide','unload'])addEventListener(end,()=>{navigator.sendBeacon('/order/'+end);fetch('/order/keep-'+end,{method:'POST',keepalive:true})});1"));
      await leave();
      await later();
      const sent = got.splice(0).filter((path) => path !== "/seen");
      check(`nor one that waits for ${what}`, !sent.length, sent);
    }
  } finally {
    await agent("DELETE", `/${id}`).catch(() => {});
    talks.forEach((socket) => socket.destroy());
    web.closeAllConnections();
    web.close();
  }
}
